use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist = manifest_dir.join("../web/dist");
    let index = dist.join("index.html");
    if !index.is_file() {
        fs::create_dir_all(&dist).expect("create ../web/dist for embed stub");
        fs::write(
            &index,
            b"<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>existan</title></head>\
<body><p>Embedded stub - run <code>npm run build</code> in <code>web/</code> before \
<code>cargo build --release</code>.</p></body></html>\n",
        )
        .expect("write stub index.html");
        println!(
            "cargo:warning=web/dist/index.html missing; wrote compile stub. Run: cd web && npm run build"
        );
    }
    println!("cargo:rerun-if-changed={}", dist.display());
    println!("cargo:rerun-if-changed={}", index.display());
}
