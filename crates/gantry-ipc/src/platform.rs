use crate::error::{IpcFoundationError, IpcFoundationResult};

/// Compile-time and runtime marker describing Named Pipe transport availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedPipePlatformSupport {
    WindowsSupported,
    Unsupported { target_os: &'static str },
}

/// Reports whether Windows Named Pipe IPC is supported on the compiled target OS.
pub const fn named_pipe_platform_support() -> NamedPipePlatformSupport {
    #[cfg(windows)]
    {
        NamedPipePlatformSupport::WindowsSupported
    }
    #[cfg(not(windows))]
    {
        NamedPipePlatformSupport::Unsupported {
            target_os: std::env::consts::OS,
        }
    }
}

/// Fail-closed gate verifying Windows Named Pipe support on the current target.
///
/// Non-Windows targets always return `Err(IpcFoundationError::UnsupportedPlatform { .. })`.
/// Direct SQLite, TCP/HTTP, or mock transport fallbacks are intentionally prohibited.
pub fn require_windows_named_pipe_support() -> IpcFoundationResult<()> {
    require_named_pipe_support_for(named_pipe_platform_support())
}

/// Deterministic helper validating an explicit [`NamedPipePlatformSupport`] disposition.
pub fn require_named_pipe_support_for(
    support: NamedPipePlatformSupport,
) -> IpcFoundationResult<()> {
    match support {
        NamedPipePlatformSupport::WindowsSupported => Ok(()),
        NamedPipePlatformSupport::Unsupported { target_os } => {
            Err(IpcFoundationError::UnsupportedPlatform { target_os })
        }
    }
}
