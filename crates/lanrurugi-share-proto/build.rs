//! Reads the `iroh` version the workspace actually resolves from `Cargo.lock`, so the transport
//! string two instances compare can never drift from the build (it once did, by hand).

fn main() {
    let lock = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock");
    println!("cargo:rerun-if-changed={lock}");
    let text = std::fs::read_to_string(lock)
        .unwrap_or_else(|e| panic!("{lock} is needed to know the iroh version: {e}"));
    let mut lines = text.lines();
    let version = loop {
        match lines.next() {
            Some("name = \"iroh\"") => {
                let line = lines.next().unwrap_or_default();
                break line
                    .strip_prefix("version = \"")
                    .and_then(|rest| rest.strip_suffix('"'))
                    .unwrap_or_else(|| panic!("unexpected Cargo.lock line after iroh: {line}"))
                    .to_string();
            }
            Some(_) => {}
            None => panic!("{lock} has no iroh package"),
        }
    };
    println!("cargo:rustc-env=LANRURUGI_IROH_VERSION={version}");
}
