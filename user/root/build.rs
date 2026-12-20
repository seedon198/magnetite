//! Embed the servers the root server starts (ADR 0027). `xtask` names each
//! ELF in a variable; without it (clippy, say) the image is empty, which the
//! loader refuses at boot.

fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    for (variable, name) in [
        ("MAGNETITE_DEVMGR", "devmgr.elf"),
        ("MAGNETITE_SERIAL", "serial.elf"),
        ("MAGNETITE_DISK", "disk.elf"),
        ("MAGNETITE_NET", "net.elf"),
        ("MAGNETITE_PACKET", "packet-server.elf"),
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
