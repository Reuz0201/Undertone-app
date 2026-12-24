fn main() {
    println!("cargo:rerun-if-env-changed=UNDERTONE_VERSION");
    tauri_build::build()
}
