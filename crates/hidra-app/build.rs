// Tauri's build script: compiles the capability/schema assets referenced by
// tauri.conf.json. The frontend itself is plain HTML+JS (no bundler — spec
// §6 keeps the stack minimal; r1-C §7: Node only when a JS framework is
// chosen).
fn main() {
    tauri_build::build()
}
