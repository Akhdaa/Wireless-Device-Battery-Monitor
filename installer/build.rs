// Checks the embedded program files (x64 and ARM64) are there and adds the icon / manifest / version info.
#[path = "../res/resources.rs"]
mod resources;
#[path = "../res/file_version.rs"]
mod file_version;

fn main() {
    println!("cargo:rerun-if-env-changed=BH_PAYLOAD_DIR");
    let dir = std::env::var("BH_PAYLOAD_DIR").expect("set BH_PAYLOAD_DIR to the folder with x64\\ and arm64\\ batteryhub-taskbar.exe");
    let manifest_dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.parent().unwrap();
    let version_path = root.join("VERSION");
    println!("cargo:rerun-if-changed={}", version_path.display());
    let version = std::fs::read_to_string(&version_path).expect("read VERSION");
    let parts: Vec<u16> = version.trim().split('.').map(|part| part.parse().expect("invalid VERSION component")).collect();
    assert!((2..=4).contains(&parts.len()), "VERSION must have two to four parts");
    let mut expected = [0; 4];
    expected[..parts.len()].copy_from_slice(&parts);
    for arch in ["x64", "arm64"] {
        let p = std::path::Path::new(&dir).join(arch).join("batteryhub-taskbar.exe");
        assert!(p.exists(), "missing payload file {}", p.display());
        println!("cargo:rerun-if-changed={}", p.display());
        let actual = file_version::product_version(&p).unwrap_or_else(|| panic!("missing product version in {}", p.display()));
        assert_eq!(actual, expected, "payload version does not match VERSION for {}", p.display());
    }
    let res = root.join("res");
    resources::embed(&res, "BatteryHub Setup", Some("BatteryHub-Taskbar-Setup.exe"));
    // Release builds carry a valid PE checksum (the linker leaves it at 0 otherwise).
    println!("cargo:rustc-link-arg-bins=/RELEASE");
}
