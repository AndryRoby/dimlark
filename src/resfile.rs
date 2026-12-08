// A 32-bit Windows resource file (.res) without rc.exe: icon, VERSIONINFO and manifest for both exes.
// build.rs includes this file with #[path], so it must not use `crate::`; the library exports it only for the tests.
// Everything is little endian. Layout: https://learn.microsoft.com/windows/win32/menurc/resourceheader

pub const RT_ICON: u16 = 3;
pub const RT_GROUP_ICON: u16 = 14;
pub const RT_VERSION: u16 = 16;
pub const RT_MANIFEST: u16 = 24;

/// Memory flags rc.exe writes: MOVEABLE | DISCARDABLE for icons, MOVEABLE | PURE | DISCARDABLE for the rest.
const FLAGS_ICON: u16 = 0x1010;
const FLAGS_GROUP_ICON: u16 = 0x1030;
const FLAGS_OTHER: u16 = 0x0030;
/// English (United States); the strings of VERSIONINFO are in code page 1200 (UTF-16).
const LANG_EN_US: u16 = 0x0409;
const CODE_PAGE_UNICODE: u16 = 0x04B0;

/// One image of an .ico file (BMP DIB or PNG bytes, unchanged).
pub struct IcoImage {
    pub width: u16,
    pub height: u16,
    pub colors: u8,
    pub planes: u16,
    pub bit_count: u16,
    pub data: Vec<u8>,
}

/// The strings of VERSIONINFO.
pub struct VersionStrings<'a> {
    pub company: &'a str,
    pub description: &'a str,
    pub internal_name: &'a str,
    pub original_filename: &'a str,
    pub product_name: &'a str,
    pub version: &'a str,
    pub copyright: &'a str,
}

/// "0.1.0" -> [0, 1, 0, 0]; up to four numbers, each one u16; anything else -> None.
pub fn parse_version(v: &str) -> Option<[u16; 4]> {
    let mut out = [0u16; 4];
    let parts: Vec<&str> = v.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    for (slot, part) in out.iter_mut().zip(&parts) {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(out)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|x| u16::from_le_bytes([x[0], x[1]]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// Reads an .ico file: ICONDIR (6 bytes) and one ICONDIRENTRY (16 bytes) per image.
pub fn parse_ico(bytes: &[u8]) -> Result<Vec<IcoImage>, String> {
    let short = || "the icon file is too short".to_string();
    if u16_at(bytes, 0).ok_or_else(short)? != 0 || u16_at(bytes, 2).ok_or_else(short)? != 1 {
        return Err("not an .ico file (ICONDIR must start with 0 and type 1)".into());
    }
    let count = u16_at(bytes, 4).ok_or_else(short)? as usize;
    if count == 0 {
        return Err("the icon file has no image".into());
    }
    let mut images = Vec::with_capacity(count);
    for i in 0..count {
        let e = 6 + 16 * i;
        let entry = bytes.get(e..e + 16).ok_or_else(short)?;
        let size = u32_at(entry, 8).unwrap_or(0) as usize;
        let offset = u32_at(entry, 12).unwrap_or(0) as usize;
        let data = offset.checked_add(size).and_then(|end| bytes.get(offset..end)).ok_or_else(|| format!("icon image {} lies outside the file", i + 1))?;
        if data.is_empty() {
            return Err(format!("icon image {} is empty", i + 1));
        }
        let mut planes = u16_at(entry, 4).unwrap_or(0);
        let mut bit_count = u16_at(entry, 6).unwrap_or(0);
        if data.starts_with(b"\x89PNG") {
            // Pillow writes 0 for PNG images; the group entry needs real values for the size choice
            if planes == 0 {
                planes = 1;
            }
            if bit_count == 0 {
                bit_count = 32;
            }
        }
        let side = |b: u8| if b == 0 { 256 } else { b as u16 };
        images.push(IcoImage { width: side(entry[0]), height: side(entry[1]), colors: entry[2], planes, bit_count, data: data.to_vec() });
    }
    Ok(images)
}

/// The empty entry every 32-bit .res file starts with (32 bytes).
pub fn empty_entry() -> [u8; 32] {
    let mut e = [0u8; 32];
    e[4] = 0x20;
    e[8..12].copy_from_slice(&[0xFF, 0xFF, 0, 0]);
    e[12..16].copy_from_slice(&[0xFF, 0xFF, 0, 0]);
    e
}

/// Appends one resource with an ordinal type and id, then zeros up to a multiple of 4.
pub fn push_entry(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&LANG_EN_US.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    pad4(out);
}

fn pad4(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// RT_GROUP_ICON: GRPICONDIR and one 14-byte GRPICONDIRENTRY per image; the images get ids first_id, first_id + 1, ...
pub fn group_icon(images: &[IcoImage], first_id: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + 14 * images.len());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (i, img) in images.iter().enumerate() {
        let side = |v: u16| if v >= 256 { 0 } else { v as u8 };
        out.push(side(img.width));
        out.push(side(img.height));
        out.push(img.colors);
        out.push(0);
        out.extend_from_slice(&img.planes.to_le_bytes());
        out.extend_from_slice(&img.bit_count.to_le_bytes());
        out.extend_from_slice(&(img.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(first_id + i as u16).to_le_bytes());
    }
    out
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// One VERSIONINFO block: wLength, wValueLength, wType, key, padding, value, padding, children (each at a multiple of
/// 4). wLength covers the whole block with its children but not the padding after it.
fn block(key: &str, value: &[u8], value_length: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0u8; 6];
    out.extend_from_slice(&utf16z(key));
    pad4(&mut out);
    out.extend_from_slice(value);
    for child in children {
        pad4(&mut out);
        out.extend_from_slice(child);
    }
    let length = out.len() as u16;
    out[0..2].copy_from_slice(&length.to_le_bytes());
    out[2..4].copy_from_slice(&value_length.to_le_bytes());
    out[4..6].copy_from_slice(&(text as u16).to_le_bytes());
    out
}

fn string(key: &str, value: &str) -> Vec<u8> {
    let chars = value.encode_utf16().count() as u16 + 1;
    block(key, &utf16z(value), chars, true, &[])
}

/// RT_VERSION: VS_VERSIONINFO with VS_FIXEDFILEINFO, StringFileInfo (040904B0) and VarFileInfo.
pub fn version_info(version: [u16; 4], s: &VersionStrings) -> Vec<u8> {
    let ms = (version[0] as u32) << 16 | version[1] as u32;
    let ls = (version[2] as u32) << 16 | version[3] as u32;
    let fixed: [u32; 13] = [
        0xFEEF04BD, // signature
        0x00010000, // structure version
        ms, ls, ms, ls, 0x3F,       // FileFlagsMask
        0,          // FileFlags
        0x00040004, // VOS_NT_WINDOWS32
        1,          // VFT_APP
        0, 0, 0,
    ];
    let fixed: Vec<u8> = fixed.iter().flat_map(|v| v.to_le_bytes()).collect();
    let strings = [
        string("CompanyName", s.company),
        string("FileDescription", s.description),
        string("FileVersion", s.version),
        string("InternalName", s.internal_name),
        string("LegalCopyright", s.copyright),
        string("OriginalFilename", s.original_filename),
        string("ProductName", s.product_name),
        string("ProductVersion", s.version),
    ];
    let table = block(&format!("{LANG_EN_US:04X}{CODE_PAGE_UNICODE:04X}"), &[], 0, true, &strings);
    let string_info = block("StringFileInfo", &[], 0, true, &[table]);
    let translation: Vec<u8> = [LANG_EN_US, CODE_PAGE_UNICODE].iter().flat_map(|v| v.to_le_bytes()).collect();
    let var_info = block("VarFileInfo", &[], 0, true, &[block("Translation", &translation, 4, false, &[])]);
    block("VS_VERSION_INFO", &fixed, 52, false, &[string_info, var_info])
}

/// The manifest with the version of dimlark's assemblyIdentity replaced ("0.1.0" -> "0.1.0.0").
pub fn manifest_with_version(manifest: &str, version: [u16; 4]) -> String {
    let marker = "name=\"dimlark\" version=\"";
    let Some(start) = manifest.find(marker).map(|i| i + marker.len()) else {
        return manifest.to_string();
    };
    let Some(len) = manifest[start..].find('"') else {
        return manifest.to_string();
    };
    format!("{}{}.{}.{}.{}{}", &manifest[..start], version[0], version[1], version[2], version[3], &manifest[start + len..])
}

/// The whole .res file: empty entry, RT_ICON 1..N, RT_GROUP_ICON 1, RT_VERSION 1, RT_MANIFEST 1.
pub fn build_res(ico: &[u8], manifest: &str, version: [u16; 4], s: &VersionStrings) -> Result<Vec<u8>, String> {
    let images = parse_ico(ico)?;
    if images.len() > 1000 {
        return Err("too many icon images".into());
    }
    if !manifest.contains("<assembly") {
        return Err("the manifest has no <assembly> element".into());
    }
    let mut out = empty_entry().to_vec();
    for (i, img) in images.iter().enumerate() {
        push_entry(&mut out, RT_ICON, 1 + i as u16, FLAGS_ICON, &img.data);
    }
    push_entry(&mut out, RT_GROUP_ICON, 1, FLAGS_GROUP_ICON, &group_icon(&images, 1));
    push_entry(&mut out, RT_VERSION, 1, FLAGS_OTHER, &version_info(version, s));
    push_entry(&mut out, RT_MANIFEST, 1, FLAGS_OTHER, manifest_with_version(manifest, version).as_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICO: &[u8] = include_bytes!("../assets/dimlark.ico");
    const MANIFEST: &str = include_str!("../assets/dimlark.manifest");

    fn strings() -> VersionStrings<'static> {
        VersionStrings {
            company: env!("CARGO_PKG_AUTHORS"),
            description: "dimlark",
            internal_name: "dimlark",
            original_filename: "dimlark.exe",
            product_name: "dimlark",
            version: "0.1.0",
            copyright: "Copyright (c) 2026",
        }
    }

    #[test]
    fn empty_entry_is_32_exact_bytes() {
        let expected: [u8; 32] = [0, 0, 0, 0, 0x20, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(empty_entry(), expected);
    }

    #[test]
    fn entry_header_and_padding() {
        let mut out = Vec::new();
        push_entry(&mut out, RT_MANIFEST, 7, FLAGS_OTHER, b"abcde");
        assert_eq!(out.len(), 32 + 8);
        assert_eq!(u32_at(&out, 0), Some(5)); // DataSize without the padding
        assert_eq!(u32_at(&out, 4), Some(32)); // HeaderSize
        assert_eq!((u16_at(&out, 8), u16_at(&out, 10)), (Some(0xFFFF), Some(RT_MANIFEST)));
        assert_eq!((u16_at(&out, 12), u16_at(&out, 14)), (Some(0xFFFF), Some(7)));
        assert_eq!(u16_at(&out, 20), Some(FLAGS_OTHER));
        assert_eq!(u16_at(&out, 22), Some(0x0409));
        assert_eq!(&out[32..37], b"abcde");
        assert_eq!(&out[37..40], &[0, 0, 0]);
    }

    #[test]
    fn ico_has_nine_images() {
        let images = parse_ico(ICO).unwrap();
        let sizes: Vec<u16> = images.iter().map(|i| i.width).collect();
        assert_eq!(sizes, [16, 20, 24, 32, 40, 48, 64, 128, 256]);
        assert!(images.iter().all(|i| i.width == i.height && i.planes == 1 && i.bit_count == 32));
        assert!(parse_ico(&ICO[..40]).is_err());
        assert!(parse_ico(b"\x00\x00\x02\x00\x01\x00").is_err());
    }

    #[test]
    fn group_icon_layout() {
        let images = parse_ico(ICO).unwrap();
        let g = group_icon(&images, 1);
        assert_eq!(g.len(), 6 + 14 * 9);
        assert_eq!((u16_at(&g, 0), u16_at(&g, 2), u16_at(&g, 4)), (Some(0), Some(1), Some(9)));
        for (i, img) in images.iter().enumerate() {
            let e = &g[6 + 14 * i..6 + 14 * (i + 1)];
            let side = if img.width == 256 { 0 } else { img.width as u8 };
            assert_eq!((e[0], e[1]), (side, side));
            assert_eq!(u32_at(e, 8), Some(img.data.len() as u32));
            assert_eq!(u16_at(e, 12), Some(i as u16 + 1));
        }
    }

    /// A test reader of VERSIONINFO blocks: (key, wType, value, children).
    struct Block {
        key: String,
        text: bool,
        value: Vec<u8>,
        children: Vec<Block>,
    }

    fn read_block(b: &[u8]) -> Block {
        let length = u16_at(b, 0).unwrap() as usize;
        let value_length = u16_at(b, 2).unwrap() as usize;
        let text = u16_at(b, 4).unwrap() == 1;
        let mut at = 6;
        let mut key = Vec::new();
        while let Some(c) = u16_at(b, at) {
            at += 2;
            if c == 0 {
                break;
            }
            key.push(c);
        }
        at = (at + 3) & !3;
        let value_bytes = if text { value_length * 2 } else { value_length };
        let value = b[at..at + value_bytes].to_vec();
        at += value_bytes;
        let mut children = Vec::new();
        loop {
            at = (at + 3) & !3;
            if at >= length {
                break;
            }
            let child_length = u16_at(b, at).unwrap() as usize;
            assert!(child_length > 0 && at + child_length <= length, "a child block overruns its parent");
            children.push(read_block(&b[at..at + child_length]));
            at += child_length;
        }
        Block { key: String::from_utf16(&key).unwrap(), text, value, children }
    }

    fn text(v: &[u8]) -> String {
        let units: Vec<u16> = v.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn version_info_walk() {
        let v = version_info(parse_version("0.1.0").unwrap(), &strings());
        assert_eq!(u16_at(&v, 0), Some(v.len() as u16));
        let root = read_block(&v);
        assert_eq!(root.key, "VS_VERSION_INFO");
        assert!(!root.text);
        assert_eq!(root.value.len(), 52);
        assert_eq!(u32_at(&root.value, 0), Some(0xFEEF04BD));
        assert_eq!(u32_at(&root.value, 8), Some(1)); // FileVersionMS = 0 << 16 | 1
        assert_eq!(u32_at(&root.value, 12), Some(0)); // FileVersionLS
        assert_eq!(u32_at(&root.value, 32), Some(0x00040004));
        let keys: Vec<&str> = root.children.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["StringFileInfo", "VarFileInfo"]);
        let table = &root.children[0].children[0];
        assert_eq!(table.key, "040904B0");
        let get = |k: &str| table.children.iter().find(|c| c.key == k).map(|c| text(&c.value)).unwrap();
        assert_eq!(get("ProductName"), "dimlark");
        assert_eq!(get("CompanyName"), env!("CARGO_PKG_AUTHORS"));
        assert_eq!(get("FileVersion"), "0.1.0");
        assert_eq!(get("OriginalFilename"), "dimlark.exe");
        assert_eq!(table.children.len(), 8);
        assert!(table.children.iter().all(|c| c.text));
        let translation = &root.children[1].children[0];
        assert_eq!(translation.key, "Translation");
        assert_eq!(translation.value, [0x09, 0x04, 0xB0, 0x04]);
    }

    #[test]
    fn parse_version_cases() {
        assert_eq!(parse_version("0.1.0"), Some([0, 1, 0, 0]));
        assert_eq!(parse_version("1.2.3.4"), Some([1, 2, 3, 4]));
        assert_eq!(parse_version("7"), Some([7, 0, 0, 0]));
        assert_eq!(parse_version("x"), None);
        assert_eq!(parse_version("1..2"), None);
        assert_eq!(parse_version("1.2.3.4.5"), None);
        assert_eq!(parse_version("0.1.0-beta"), None);
        assert_eq!(parse_version("70000.0.0"), None);
    }

    #[test]
    fn manifest_has_pmv2_comctl6_asinvoker() {
        for needle in ["PerMonitorV2", "true/pm", "Microsoft.Windows.Common-Controls", "version=\"6.0.0.0\"", "level=\"asInvoker\"", "uiAccess=\"false\""] {
            assert!(MANIFEST.contains(needle), "{needle}");
        }
        assert!(!MANIFEST.starts_with('\u{feff}'));
        let m = manifest_with_version(MANIFEST, [1, 2, 3, 0]);
        assert!(m.contains("name=\"dimlark\" version=\"1.2.3.0\""));
        assert!(m.contains("version=\"6.0.0.0\""));
    }

    #[test]
    fn whole_res_file() {
        let res = build_res(ICO, MANIFEST, [0, 1, 0, 0], &strings()).unwrap();
        assert_eq!(&res[..32], &empty_entry());
        // walk the entries: 9 icons, 1 group, 1 version, 1 manifest, each aligned to 4
        let mut at = 32;
        let mut kinds = Vec::new();
        while at < res.len() {
            let size = u32_at(&res, at).unwrap() as usize;
            kinds.push((u16_at(&res, at + 10).unwrap(), u16_at(&res, at + 14).unwrap()));
            at += 32 + size;
            at = (at + 3) & !3;
        }
        assert_eq!(at, res.len());
        let mut expected: Vec<(u16, u16)> = (1..=9).map(|i| (RT_ICON, i)).collect();
        expected.extend([(RT_GROUP_ICON, 1), (RT_VERSION, 1), (RT_MANIFEST, 1)]);
        assert_eq!(kinds, expected);
        assert!(build_res(b"nope", MANIFEST, [0, 1, 0, 0], &strings()).is_err());
    }
}
