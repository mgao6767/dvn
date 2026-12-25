//! Give the Windows program the product details that its file properties show.
//!
//! The linker takes a compiled resource file. This one holds a single version resource,
//! which is simple enough to write without a resource compiler.
use std::{env, fs, path::Path};

/// A block of a version resource: its length, the length of its value, whether that is text,
/// a name, the value and further blocks. Values and blocks start at multiples of four.
fn block(name: &str, text: bool, value: &[u8], inner: &[Vec<u8>]) -> Vec<u8> {
    let units = if text { value.len() / 2 } else { value.len() };
    let mut out = vec![0, 0];
    out.extend((units as u16).to_le_bytes());
    out.extend(u16::from(text).to_le_bytes());
    out.extend(wide(name));
    pad(&mut out);
    out.extend(value);
    for item in inner {
        pad(&mut out);
        out.extend(item)
    }
    let length = (out.len() as u16).to_le_bytes();
    out[..2].copy_from_slice(&length);
    out
}
fn wide(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().chain([0]);
    units.flat_map(u16::to_le_bytes).collect()
}
fn pad(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(4), 0)
}
fn number(name: &str) -> u32 {
    env::var(name).unwrap().parse().unwrap()
}
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let author = env::var("CARGO_PKG_AUTHORS").unwrap();
    let high = number("CARGO_PKG_VERSION_MAJOR") << 16 | number("CARGO_PKG_VERSION_MINOR");
    let low = number("CARGO_PKG_VERSION_PATCH") << 16;
    // Signature, structure version, file and product version, flags, Windows, application.
    let fixed = [
        0xFEEF_04BD,
        0x1_0000,
        high,
        low,
        high,
        low,
        0x3F,
        0,
        0x4_0004,
        1,
        0,
        0,
        0,
    ];
    let texts = [
        ("CompanyName", author.clone()),
        (
            "FileDescription",
            env::var("CARGO_PKG_DESCRIPTION").unwrap(),
        ),
        ("FileVersion", version.clone()),
        ("InternalName", "dvn".into()),
        (
            "LegalCopyright",
            format!("Copyright (c) 2026 {author}. MIT License."),
        ),
        ("OriginalFilename", "dvn.exe".into()),
        ("ProductName", "dvn".into()),
        ("ProductVersion", version),
    ]
    .map(|(name, text)| block(name, true, &wide(&text), &[]));
    // American English in Unicode, once as text and once as numbers.
    let table = block("040904B0", true, &[], &texts);
    let language = block("Translation", false, &[0x09, 0x04, 0xB0, 0x04], &[]);
    let value: Vec<u8> = fixed.iter().flat_map(|n: &u32| n.to_le_bytes()).collect();
    let info = block(
        "VS_VERSION_INFO",
        false,
        &value,
        &[
            block("StringFileInfo", true, &[], &[table]),
            block("VarFileInfo", true, &[], &[language]),
        ],
    );
    // A resource has two lengths, its type and name as numbers, and 16 bytes of attributes.
    // An empty one marks the file as 32-bit. Type 16 is a version.
    let resource = |kind: u16, name: u16, language: u16, data: &[u8]| {
        let mut out = Vec::new();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(32u32.to_le_bytes());
        for n in [0xFFFF, kind, 0xFFFF, name, 0, 0, 0, language, 0, 0, 0, 0] {
            out.extend(n.to_le_bytes())
        }
        out.extend(data);
        pad(&mut out);
        out
    };
    let file = [resource(0, 0, 0, &[]), resource(16, 1, 0x0409, &info)].concat();
    let path = Path::new(&env::var("OUT_DIR").unwrap()).join("version.res");
    fs::write(&path, file).unwrap();
    println!("cargo::rustc-link-arg-bins={}", path.display());
}
