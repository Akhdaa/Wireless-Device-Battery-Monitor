//! BatteryHub Taskbar setup: install, update, reinstall, downgrade or uninstall the taskbar
//! edition, with a window, or silently with /S.
#![windows_subsystem = "windows"]

#[path = "../setup.rs"]
mod setup;
#[path = "../window.rs"]
mod window;

const PAYLOAD_X64: &[u8] = include_bytes!(concat!(env!("BH_PAYLOAD_DIR"), "/x64/batteryhub-taskbar.exe"));
const PAYLOAD_ARM64: &[u8] = include_bytes!(concat!(env!("BH_PAYLOAD_DIR"), "/arm64/batteryhub-taskbar.exe"));

/// The program for this machine's real processor: an x64 setup runs emulated on Windows ARM, so
/// the emulated architecture says nothing (IsWow64Process2 reports the native one).
fn payload() -> &'static [u8] {
    use windows::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_ARM64;
    use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
    let (mut process, mut native) = Default::default();
    let arm = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) }.is_ok() && native == IMAGE_FILE_MACHINE_ARM64;
    if arm { PAYLOAD_ARM64 } else { PAYLOAD_X64 }
}

fn main() {
    let ed = batteryhub::install::TASKBAR;
    let o = setup::parse_opts(std::env::args().skip(1));
    // The language chosen in the program, else Windows' own.
    batteryhub::i18n::set_language(&batteryhub::util::reg_get_string(ed.settings_key, "Language").unwrap_or_default());
    let payload = payload();
    let code = if o.silent { setup::run_silent(&ed, payload, &o) } else { window::run(ed, payload, &o) };
    std::process::exit(code);
}
