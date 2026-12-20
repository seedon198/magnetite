//! Embed the programs the root task loads (ADR 0024). `xtask` names each ELF
//! in a variable; without it (clippy, say) the image is empty, which the root
//! task's loader refuses at boot.

fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    for (variable, name) in [
        ("MAGNETITE_HELLO", "hello.elf"),
        ("MAGNETITE_EDU", "edu.elf"),
        ("MAGNETITE_DEVMGR", "devmgr.elf"),
        ("MAGNETITE_SERIAL", "serial.elf"),
        ("MAGNETITE_SERIAL_FAULT", "serial-fault.elf"),
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
        let image = match std::env::var_os(variable) {
            Some(path) => {
                let path = std::path::PathBuf::from(path);
                println!("cargo:rerun-if-changed={}", path.display());
                std::fs::read(path).expect("read an embedded program")
            }
            None => Vec::new(),
        };
        std::fs::write(out.join(name), image).expect("write a program image");
    }
}
