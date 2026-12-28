//! The WebView never receives a refresh credential. Each origin and user has a separate vault entry.
#[cfg(windows)]
mod vault {
    use std::io;
    use windows_sys::Win32::{Foundation::ERROR_NOT_FOUND, Security::Credentials::*};

    fn target(key: &str) -> Vec<u16> {
        format!("NaiNote/{key}").encode_utf16().chain([0]).collect()
    }
    fn missing() -> io::Result<()> {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            Ok(())
        } else {
            Err(e)
        }
    }
    pub fn write(key: &str, secret: &str) -> io::Result<()> {
        let mut name = target(key);
        let mut bytes = secret.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: both buffers live through the synchronous call and the name is NUL terminated.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub fn read(key: &str) -> io::Result<Option<String>> {
        let mut credential = std::ptr::null_mut();
        // SAFETY: CredReadW initializes the output on success. Copy its blob before CredFree.
        unsafe {
            if CredReadW(target(key).as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) == 0 {
                missing()?;
                return Ok(None);
            }
            let c = &*credential;
            let bytes = if c.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(credential.cast());
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| io::ErrorKind::InvalidData.into())
        }
    }
    pub fn delete(key: &str) -> io::Result<()> {
        // SAFETY: the temporary UTF-16 target is NUL terminated and live for this call.
        if unsafe { CredDeleteW(target(key).as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            missing()?
        }
        Ok(())
    }
}
#[cfg(not(windows))]
mod vault {
    use std::io;
    pub fn write(_: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn read(_: &str) -> io::Result<Option<String>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn delete(_: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
pub use vault::*;
