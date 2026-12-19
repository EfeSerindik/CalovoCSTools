//! Minimal native DLL injection for Windows.
//!
//! Uses the standard remote-thread technique: the DLL path is written into the
//! target process, then `LoadLibraryW` is called there with `CreateRemoteThread`.
//! Only `.dll` files are accepted.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
}

/// Returns an absolute, validated path to an existing `.dll` file.
pub fn validate_dll_path(path: &Path) -> Result<PathBuf, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("dll") {
        return Err("Only .dll files are supported.".to_string());
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| format!("DLL file not found: {}", path.display()))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| format!("Cannot read DLL file: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a file.".to_string());
    }
    Ok(strip_verbatim_prefix(canonical))
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

#[cfg(windows)]
mod platform {
    use super::{ProcessInfo, validate_dll_path};
    use std::ffi::c_void;
    use std::mem::{size_of, transmute};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
    };
    use windows_sys::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
        IMAGE_FILE_MACHINE_I386,
    };
    use windows_sys::Win32::System::Threading::{
        CreateRemoteThread, GetCurrentProcess, GetExitCodeThread, IsWow64Process2,
        LPTHREAD_START_ROUTINE, OpenProcess, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
        PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, WaitForSingleObject,
    };

    /// Small RAII wrapper for a Win32 handle.
    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn new(handle: HANDLE) -> Option<Self> {
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(handle))
            }
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error() -> String {
        let code = unsafe { GetLastError() };
        std::io::Error::from_raw_os_error(code as i32).to_string()
    }

    fn process_machine(process: HANDLE) -> Option<IMAGE_FILE_MACHINE> {
        let mut process_machine: IMAGE_FILE_MACHINE = 0;
        let mut native_machine: IMAGE_FILE_MACHINE = 0;
        let ok = unsafe { IsWow64Process2(process, &mut process_machine, &mut native_machine) };
        if ok == 0 {
            return None;
        }
        Some(if process_machine != 0 {
            process_machine
        } else {
            native_machine
        })
    }

    fn machine_name(machine: IMAGE_FILE_MACHINE) -> &'static str {
        match machine {
            IMAGE_FILE_MACHINE_AMD64 => "64-bit (x64)",
            IMAGE_FILE_MACHINE_I386 => "32-bit (x86)",
            IMAGE_FILE_MACHINE_ARM64 => "ARM64",
            _ => "unknown",
        }
    }

    /// Lists running processes, sorted by name. Skips the idle process and this app.
    pub fn list_processes() -> Result<Vec<ProcessInfo>, String> {
        let snapshot = OwnedHandle::new(unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
        })
        .ok_or_else(|| format!("CreateToolhelp32Snapshot failed: {}", last_error()))?;

        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut processes = Vec::new();
        let current_pid = std::process::id();
        let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
        while more != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if entry.th32ProcessID != 0 && entry.th32ProcessID != current_pid && !name.is_empty() {
                processes.push(ProcessInfo {
                    pid: entry.th32ProcessID,
                    name,
                });
            }
            more = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
        }
        processes.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.pid.cmp(&b.pid))
        });
        Ok(processes)
    }

    /// Injects a DLL into the target process by calling `LoadLibraryW` in a remote thread.
    pub fn inject_dll(pid: u32, dll_path: &Path) -> Result<(), String> {
        let dll = validate_dll_path(dll_path)?;
        if pid == 0 {
            return Err("Select a valid target process.".to_string());
        }

        let access = PROCESS_CREATE_THREAD
            | PROCESS_QUERY_INFORMATION
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_VM_READ;
        let process = OwnedHandle::new(unsafe { OpenProcess(access, 0, pid) }).ok_or_else(|| {
            format!(
                "Cannot open process {pid} ({}). Try running as administrator.",
                last_error()
            )
        })?;

        // Refuse architecture mismatches early, because LoadLibraryW would be resolved
        // from the wrong kernel32 and the remote thread would fail.
        if let (Some(current), Some(target)) = (
            process_machine(unsafe { GetCurrentProcess() }),
            process_machine(process.raw()),
        ) {
            if current != target {
                return Err(format!(
                    "Architecture mismatch: target process is {}, injector is {}.",
                    machine_name(target),
                    machine_name(current)
                ));
            }
        }

        let kernel32 = wide("kernel32.dll");
        let module = unsafe { GetModuleHandleW(kernel32.as_ptr()) };
        if module.is_null() {
            return Err("Cannot resolve kernel32.dll.".to_string());
        }
        let Some(load_library) = (unsafe { GetProcAddress(module, b"LoadLibraryW\0".as_ptr()) })
        else {
            return Err("Cannot resolve LoadLibraryW.".to_string());
        };
        let start: LPTHREAD_START_ROUTINE = unsafe { transmute(load_library) };

        let wide_path: Vec<u16> = dll
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes = wide_path.len() * size_of::<u16>();

        let remote = unsafe {
            VirtualAllocEx(
                process.raw(),
                std::ptr::null(),
                bytes,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if remote.is_null() {
            return Err(format!("VirtualAllocEx failed: {}", last_error()));
        }

        let mut written = 0usize;
        let write_ok = unsafe {
            WriteProcessMemory(
                process.raw(),
                remote,
                wide_path.as_ptr() as *const c_void,
                bytes,
                &mut written,
            )
        };
        if write_ok == 0 || written != bytes {
            let error = last_error();
            unsafe {
                VirtualFreeEx(process.raw(), remote, 0, MEM_RELEASE);
            }
            return Err(format!("WriteProcessMemory failed: {error}"));
        }

        let thread = OwnedHandle::new(unsafe {
            CreateRemoteThread(
                process.raw(),
                std::ptr::null(),
                0,
                start,
                remote,
                0,
                std::ptr::null_mut(),
            )
        });
        let Some(thread) = thread else {
            let error = last_error();
            unsafe {
                VirtualFreeEx(process.raw(), remote, 0, MEM_RELEASE);
            }
            return Err(format!("CreateRemoteThread failed: {error}"));
        };

        let wait = unsafe { WaitForSingleObject(thread.raw(), 10_000) };
        if wait == WAIT_TIMEOUT {
            // The remote thread may still read the path buffer, so leave it allocated.
            return Err(
                "Timed out waiting for LoadLibraryW. The DLL may still finish loading.".to_string(),
            );
        }

        let mut exit_code: u32 = 0;
        let code_ok = unsafe { GetExitCodeThread(thread.raw(), &mut exit_code) };
        unsafe {
            VirtualFreeEx(process.raw(), remote, 0, MEM_RELEASE);
        }
        if wait != WAIT_OBJECT_0 || code_ok == 0 {
            return Err(format!("Remote thread failed: {}", last_error()));
        }
        if exit_code == 0 {
            return Err(
                "LoadLibraryW returned NULL. The DLL may be invalid or built for the wrong architecture."
                    .to_string(),
            );
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::ProcessInfo;
    use std::path::Path;

    pub fn list_processes() -> Result<Vec<ProcessInfo>, String> {
        Err("DLL injection is only supported on Windows.".to_string())
    }

    pub fn inject_dll(_pid: u32, _dll_path: &Path) -> Result<(), String> {
        Err("DLL injection is only supported on Windows.".to_string())
    }
}

pub use platform::{inject_dll, list_processes};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dll_extension_is_accepted() {
        assert!(validate_dll_path(Path::new("module.exe")).is_err());
        assert!(validate_dll_path(Path::new("readme.txt")).is_err());
        assert!(validate_dll_path(Path::new("no_extension")).is_err());
        let missing = std::env::temp_dir().join("calovo_missing_inject_test.dll");
        let _ = std::fs::remove_file(&missing);
        assert!(validate_dll_path(&missing).is_err());
    }

    #[test]
    fn accepts_existing_dll_file() {
        let path = std::env::temp_dir().join(format!(
            "calovo_inject_test_{}.DLL",
            std::process::id()
        ));
        std::fs::write(&path, b"").unwrap();
        let resolved = validate_dll_path(&path).unwrap();
        assert!(resolved.is_absolute());
        assert_eq!(
            resolved
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("dll")),
            Some(true)
        );
        let _ = std::fs::remove_file(&path);
    }
}
