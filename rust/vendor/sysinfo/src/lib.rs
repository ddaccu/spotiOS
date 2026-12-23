//! Minimal iOS-compatible `sysinfo` shim avoiding macOS-only `libc::proc_pidinfo`.

#[derive(Debug, Default)]
pub struct System;

impl System {
    pub fn new() -> Self {
        Self
    }

    pub fn new_all() -> Self {
        Self
    }

    pub fn name() -> Option<String> {
        Some("iOS".to_string())
    }

    pub fn os_version() -> Option<String> {
        Some("18.0".to_string())
    }

    pub fn long_os_version() -> Option<String> {
        Some("iOS 18.0".to_string())
    }

    pub fn kernel_version() -> Option<String> {
        Some("24.0.0".to_string())
    }

    pub fn kernel_long_version() -> String {
        "Darwin Kernel Version 24.0.0".to_string()
    }

    pub fn host_name() -> Option<String> {
        Some("iPhone".to_string())
    }

    pub fn cpu_arch() -> String {
        std::env::consts::ARCH.to_string()
    }

    pub fn distribution_id() -> String {
        "ios".to_string()
    }

    pub fn uptime() -> u64 {
        0
    }

    pub fn boot_time() -> u64 {
        0
    }
}
