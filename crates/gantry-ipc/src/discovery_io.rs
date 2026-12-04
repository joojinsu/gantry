use std::path::Path;

use gantry_adapters::ProfileIdentity;

use crate::client_error::{IpcClientError, IpcClientResult, IpcLocalErrorCode};
use crate::discovery::{RuntimeMetadata, MAX_RUNTIME_METADATA_BYTES};
use crate::error::IpcFoundationError;
use crate::token::SessionToken;

/// Maximum `.token` file size permitted on disk (64 hex chars + margin, rejected if larger).
pub const MAX_TOKEN_FILE_BYTES: usize = 128;

#[cfg(target_os = "windows")]
mod win32_discovery {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    use gantry_adapters::{
        verify_runtime_directory, CurrentUserSecurityDescriptor, WindowsOsSingletonAdapter,
    };
    use gantry_app::{AppError, AppResult, OsSingletonPort, ProcessLiveness};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DeleteFileW, FlushFileBuffers, GetFileInformationByHandle,
        GetFinalPathNameByHandleW, MoveFileExW, ReadFile, WriteFile, BY_HANDLE_FILE_INFORMATION,
        CREATE_ALWAYS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
        FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        OPEN_EXISTING,
    };

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_z(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    fn strip_verbatim(s: &str) -> String {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            s.to_string()
        }
    }

    fn query_file_info(handle: HANDLE, op: &str) -> AppResult<BY_HANDLE_FILE_INFORMATION> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(AppError::Filesystem {
                operation: op.to_string(),
                message: format!(
                    "GetFileInformationByHandle failed: {}",
                    std::io::Error::last_os_error()
                ),
            });
        }
        Ok(info)
    }

    fn query_final_path(handle: HANDLE, op: &str) -> AppResult<String> {
        let mut buf = vec![0u16; 512];
        loop {
            let len = unsafe {
                GetFinalPathNameByHandleW(
                    handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    FILE_NAME_NORMALIZED,
                )
            };
            if len == 0 {
                return Err(AppError::Filesystem {
                    operation: op.to_string(),
                    message: format!(
                        "GetFinalPathNameByHandleW failed: {}",
                        std::io::Error::last_os_error()
                    ),
                });
            }
            if (len as usize) < buf.len() {
                let raw = String::from_utf16_lossy(&buf[..len as usize]);
                return Ok(strip_verbatim(&raw).to_ascii_lowercase());
            }
            buf.resize(len as usize + 1, 0);
        }
    }

    fn verify_non_reparse_regular_file(
        handle: HANDLE,
        expected: &Path,
        op: &str,
    ) -> AppResult<u64> {
        let info = query_file_info(handle, op)?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0
        {
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: "discovery artifact has forbidden reparse or directory attributes"
                    .to_string(),
            });
        }
        let final_path = query_final_path(handle, op)?;
        let expected_norm = expected
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        if final_path != expected_norm {
            return Err(AppError::PolicyViolation {
                rule: "SYMLINK_REPARSE_ESCAPE".to_string(),
                message: "discovery artifact final path diverged from expected runtime directory"
                    .to_string(),
            });
        }
        let size = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
        Ok(size)
    }

    fn atomic_write_acl_file(
        runtime_dir: &Path,
        final_path: &Path,
        temp_tag: &str,
        bytes: &[u8],
    ) -> AppResult<()> {
        verify_runtime_directory(runtime_dir)?;
        let sd = CurrentUserSecurityDescriptor::for_current_user()?;
        let sa = sd.as_security_attributes();

        let tid = format!("{:?}", std::thread::current().id())
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>();
        let tmp_name = format!("{temp_tag}.tmp.{}.{tid}", std::process::id());
        let tmp_path = runtime_dir.join(tmp_name);
        let wide_tmp = to_wide_z(tmp_path.as_os_str());
        let wide_final = to_wide_z(final_path.as_os_str());

        let handle = unsafe {
            CreateFileW(
                wide_tmp.as_ptr(),
                GENERIC_WRITE,
                0,
                &sa,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(AppError::Filesystem {
                operation: "create_discovery_temp_file".to_string(),
                message: format!("CreateFileW failed: {}", std::io::Error::last_os_error()),
            });
        }

        let write_result = (|| -> AppResult<()> {
            let guard = HandleGuard(handle);
            let _ =
                verify_non_reparse_regular_file(guard.0, &tmp_path, "verify_discovery_temp_file")?;

            let mut offset = 0usize;
            while offset < bytes.len() {
                let mut written: u32 = 0;
                let chunk = &bytes[offset..];
                let chunk_len = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
                let ok = unsafe {
                    WriteFile(guard.0, chunk.as_ptr(), chunk_len, &mut written, null_mut())
                };
                if ok == 0 || written == 0 {
                    return Err(AppError::Filesystem {
                        operation: "write_discovery_temp_file".to_string(),
                        message: format!("WriteFile failed: {}", std::io::Error::last_os_error()),
                    });
                }
                offset += written as usize;
            }

            // Disk durability ONLY (FlushFileBuffers is strictly allowed on disk files, NEVER pipes).
            if unsafe { FlushFileBuffers(guard.0) } == 0 {
                return Err(AppError::Filesystem {
                    operation: "flush_discovery_temp_file".to_string(),
                    message: format!(
                        "FlushFileBuffers failed: {}",
                        std::io::Error::last_os_error()
                    ),
                });
            }
            drop(guard);

            if unsafe {
                MoveFileExW(
                    wide_tmp.as_ptr(),
                    wide_final.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            } == 0
            {
                return Err(AppError::Filesystem {
                    operation: "replace_discovery_file".to_string(),
                    message: format!("MoveFileExW failed: {}", std::io::Error::last_os_error()),
                });
            }
            Ok(())
        })();

        if write_result.is_err() {
            unsafe {
                let _ = DeleteFileW(wide_tmp.as_ptr());
            }
        }
        write_result
    }

    pub fn token_file_path(identity: &ProfileIdentity) -> std::path::PathBuf {
        identity
            .runtime_dir
            .join(format!("engine-{}.token", identity.profile_hash))
    }

    pub fn metadata_file_path(identity: &ProfileIdentity) -> std::path::PathBuf {
        identity
            .runtime_dir
            .join(format!("engine-{}.runtime.json", identity.profile_hash))
    }

    /// Publishes `.token` first, then `.runtime.json` atomically with user-only SDDL ACLs.
    pub fn publish_runtime_discovery(
        identity: &ProfileIdentity,
        token: &SessionToken,
        metadata: &RuntimeMetadata,
    ) -> AppResult<()> {
        metadata
            .validate_against_identity(identity)
            .map_err(|err| AppError::Configuration {
                message: format!("invalid runtime metadata before publish: {err}"),
            })?;
        let token_path = token_file_path(identity);
        let meta_path = metadata_file_path(identity);

        let token_res = token.with_hex_str(|hex| {
            atomic_write_acl_file(
                &identity.runtime_dir,
                &token_path,
                &format!("engine-{}.token", identity.profile_hash),
                hex.as_bytes(),
            )
        });
        if let Err(err) = token_res {
            let _ = remove_runtime_discovery(identity);
            return Err(err);
        }

        let json_bytes = serde_json::to_vec(metadata).map_err(|err| AppError::Configuration {
            message: format!("failed serializing runtime metadata: {err}"),
        })?;
        if json_bytes.len() > MAX_RUNTIME_METADATA_BYTES {
            let _ = remove_runtime_discovery(identity);
            return Err(AppError::Configuration {
                message: "serialized runtime metadata exceeded MAX_RUNTIME_METADATA_BYTES"
                    .to_string(),
            });
        }
        if let Err(err) = atomic_write_acl_file(
            &identity.runtime_dir,
            &meta_path,
            &format!("engine-{}.runtime.json", identity.profile_hash),
            &json_bytes,
        ) {
            let _ = remove_runtime_discovery(identity);
            return Err(err);
        }
        Ok(())
    }

    /// Best-effort synchronous teardown deletion: `.runtime.json` first, then `.token`.
    pub fn remove_runtime_discovery(identity: &ProfileIdentity) -> Vec<&'static str> {
        let mut codes = Vec::new();
        for (path, code) in [
            (metadata_file_path(identity), "REMOVE_RUNTIME_JSON_FAILED"),
            (token_file_path(identity), "REMOVE_TOKEN_FILE_FAILED"),
        ] {
            if path.exists() && std::fs::remove_file(&path).is_err() {
                codes.push(code);
            }
        }
        codes
    }

    fn read_verified_bounded_file(
        path: &Path,
        max_bytes: usize,
        err_code: IpcLocalErrorCode,
    ) -> IpcClientResult<Vec<u8>> {
        let wide = to_wide_z(path.as_os_str());
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(IpcClientError::TransportBeforeDispatch {
                code: err_code,
                retryable: false,
            });
        }
        let guard = HandleGuard(handle);
        let size = verify_non_reparse_regular_file(guard.0, path, "read_discovery_file").map_err(
            |_| IpcClientError::TransportBeforeDispatch {
                code: err_code,
                retryable: false,
            },
        )?;
        if size == 0 || size > max_bytes as u64 {
            return Err(IpcClientError::TransportBeforeDispatch {
                code: err_code,
                retryable: false,
            });
        }
        let mut out = vec![0u8; max_bytes];
        let mut total = 0usize;
        loop {
            let mut read_len: u32 = 0;
            let rem = out.len().saturating_sub(total);
            if rem == 0 {
                // Probe 1 extra byte to ensure file did not grow beyond cap during read.
                let mut extra = [0u8; 1];
                let mut extra_read: u32 = 0;
                let ok = unsafe {
                    ReadFile(guard.0, extra.as_mut_ptr(), 1, &mut extra_read, null_mut())
                };
                if ok != 0 && extra_read > 0 {
                    crate::token::zeroize_bytes(&mut out);
                    return Err(IpcClientError::TransportBeforeDispatch {
                        code: err_code,
                        retryable: false,
                    });
                }
                break;
            }
            let ok = unsafe {
                ReadFile(
                    guard.0,
                    out[total..].as_mut_ptr(),
                    rem as u32,
                    &mut read_len,
                    null_mut(),
                )
            };
            if ok == 0 {
                crate::token::zeroize_bytes(&mut out);
                return Err(IpcClientError::TransportBeforeDispatch {
                    code: err_code,
                    retryable: false,
                });
            }
            if read_len == 0 {
                break;
            }
            total += read_len as usize;
        }
        out.truncate(total);
        Ok(out)
    }

    pub fn read_verified_discovery(
        identity: &ProfileIdentity,
    ) -> IpcClientResult<(RuntimeMetadata, SessionToken)> {
        if std::fs::symlink_metadata(&identity.runtime_dir).is_err() {
            return Err(IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false,
            });
        }
        verify_runtime_directory(&identity.runtime_dir).map_err(|_| {
            IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false,
            }
        })?;

        let meta_path = metadata_file_path(identity);
        let raw_meta = read_verified_bounded_file(
            &meta_path,
            MAX_RUNTIME_METADATA_BYTES,
            IpcLocalErrorCode::RuntimeMetadataInvalid,
        )?;
        let meta = RuntimeMetadata::parse_json_bytes(&raw_meta).map_err(|_| {
            IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false,
            }
        })?;
        meta.validate_against_identity(identity).map_err(|_| {
            IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false,
            }
        })?;

        let os = WindowsOsSingletonAdapter::new();
        if os.verify_process_liveness(meta.pid, Some(meta.started_at_unix_ms))
            != ProcessLiveness::Alive
        {
            return Err(IpcClientError::TransportBeforeDispatch {
                code: IpcLocalErrorCode::RuntimeMetadataInvalid,
                retryable: false,
            });
        }

        let token_path = identity.runtime_dir.join(&meta.token_file_name);
        let mut raw_token = read_verified_bounded_file(
            &token_path,
            MAX_TOKEN_FILE_BYTES,
            IpcLocalErrorCode::TokenUnavailable,
        )?;
        let parsed = std::str::from_utf8(&raw_token)
            .map_err(|_| IpcFoundationError::InvalidTokenFormat)
            .and_then(SessionToken::parse_hex);
        crate::token::zeroize_bytes(&mut raw_token);
        let token = parsed.map_err(|_| IpcClientError::TransportBeforeDispatch {
            code: IpcLocalErrorCode::TokenUnavailable,
            retryable: false,
        })?;

        Ok((meta, token))
    }
}

#[cfg(target_os = "windows")]
pub use win32_discovery::{
    metadata_file_path, publish_runtime_discovery, read_verified_discovery,
    remove_runtime_discovery, token_file_path,
};

#[cfg(not(target_os = "windows"))]
pub fn publish_runtime_discovery(
    _identity: &ProfileIdentity,
    _token: &SessionToken,
    _metadata: &RuntimeMetadata,
) -> gantry_app::AppResult<()> {
    Err(gantry_app::AppError::Configuration {
        message: "Windows Named Pipe discovery publisher requires Windows host".to_string(),
    })
}

#[cfg(not(target_os = "windows"))]
pub fn remove_runtime_discovery(_identity: &ProfileIdentity) -> Vec<&'static str> {
    Vec::new()
}

#[cfg(not(target_os = "windows"))]
pub fn read_verified_discovery(
    _identity: &ProfileIdentity,
) -> IpcClientResult<(RuntimeMetadata, SessionToken)> {
    Err(IpcClientError::TransportBeforeDispatch {
        code: IpcLocalErrorCode::RuntimeMetadataInvalid,
        retryable: false,
    })
}
