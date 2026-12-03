//! Embed the program the root task loads (ADR 0024). `xtask` names its ELF in
//! `MAGNETITE_HELLO`; without it (clippy, say) the image is empty, which the
//! root task's loader refuses at boot.

fn main() {
    println!("cargo:rerun-if-env-changed=MAGNETITE_HELLO");
    let image = match std::env::var_os("MAGNETITE_HELLO") {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            println!("cargo:rerun-if-changed={}", path.display());
            std::fs::read(path).expect("read the program MAGNETITE_HELLO names")
        }
        None => Vec::new(),
    };
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("hello.elf"), image).expect("write the program image");
}
