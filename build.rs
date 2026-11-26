//! Compiles KiCad's API definitions (`proto/`) into a file descriptor set, with their comments,
//! which the binary embeds to encode and decode every message of the API by its name.

use std::path::{Path, PathBuf};

fn protos(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("proto directory") {
        let path = entry.expect("proto entry").path();
        if path.is_dir() {
            protos(&path, out);
        } else if path.extension().is_some_and(|e| e == "proto") {
            out.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=proto");
    let mut files = Vec::new();
    protos(Path::new("proto"), &mut files);
    files.sort();
    let set = protox::Compiler::new(["proto"])
        .expect("compiler")
        .include_imports(true)
        .include_source_info(true)
        .open_files(&files)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .encode_file_descriptor_set();
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("kicad_api.bin");
    std::fs::write(out, set).expect("descriptor set");
}
