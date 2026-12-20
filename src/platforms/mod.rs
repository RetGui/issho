#[cfg(target_os = "windows")]
mod windows_platform;

#[cfg(target_os = "macos")]
mod macos_platform;

#[cfg(target_os = "linux")]
mod linux_platform;

mod access_platform;
mod blank_platform;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
mod calendar;

pub use access_platform::AccessPlatform;
pub use blank_platform::BlankPlatform;
#[cfg(target_os = "linux")]
pub(crate) use linux_platform::LinuxPlatform;
#[cfg(target_os = "linux")]
pub use linux_platform::{LinuxEventLoop, LinuxTextCluster, LinuxTextLayout};
#[cfg(target_os = "macos")]
pub use macos_platform::MacOsPlatform;
#[cfg(target_os = "windows")]
pub use windows_platform::WindowsPlatform;
