//! Minimal native DLL injection for Windows.
//!
//! Uses the standard remote-thread technique: the DLL path and a small x64 stub
//! are written into the target process, then `CreateRemoteThread` runs the stub,
//! which calls `LoadLibraryExW` with the DLL-folder search flags.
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
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
        Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_FLAGS,
    };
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

    fn module_info_in_process(pid: u32, module_name: &str) -> Option<(usize, u32)> {
        let snapshot = OwnedHandle::new(unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
        })?;
        let mut entry = MODULEENTRY32W::default();
        entry.dwSize = size_of::<MODULEENTRY32W>() as u32;
        let mut more = unsafe { Module32FirstW(snapshot.raw(), &mut entry) };
        while more != 0 {
            let end = entry
                .szModule
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szModule.len());
            let name = String::from_utf16_lossy(&entry.szModule[..end]);
            if name.eq_ignore_ascii_case(module_name) {
                return Some((entry.modBaseAddr as usize, entry.modBaseSize));
            }
            more = unsafe { Module32NextW(snapshot.raw(), &mut entry) };
        }
        None
    }

    fn own_module_handle(module_name: &str) -> Option<HANDLE> {
        let name = wide(module_name);
        let handle = unsafe { GetModuleHandleW(name.as_ptr()) };
        if handle.is_null() { None } else { Some(handle) }
    }

    /// Resolves a kernel32 export to the address it has inside the target process.
    /// `GetProcAddress` follows export forwarders, so the function can live in
    /// kernelbase.dll; both cases are handled.
    fn remote_proc_address(pid: u32, proc_name: &[u8]) -> Result<usize, String> {
        let proc_label = String::from_utf8_lossy(&proc_name[..proc_name.len().saturating_sub(1)]);
        let kernel32 = own_module_handle("kernel32.dll")
            .ok_or_else(|| "Cannot resolve kernel32.dll.".to_string())?;
        let Some(proc) = (unsafe { GetProcAddress(kernel32, proc_name.as_ptr()) }) else {
            return Err(format!("Cannot resolve {proc_label}."));
        };
        let local = proc as usize;
        let own_pid = std::process::id();
        let owner = ["kernel32.dll", "kernelbase.dll"]
            .into_iter()
            .find_map(|name| {
                let (base, size) = module_info_in_process(own_pid, name)?;
                (local >= base && local < base.saturating_add(size as usize))
                    .then_some((name, base))
            });
        Ok(match owner {
            Some((name, base)) => {
                let target_base = module_info_in_process(pid, name)
                    .map(|(base, _)| base)
                    .unwrap_or(base);
                target_base.wrapping_add(local - base)
            }
            None => local,
        })
    }

    /// Builds x64 machine code that calls
    /// `LoadLibraryExW(lpFileName /* rcx */, NULL, flags)` and returns.
    fn x64_load_stub(load_library_ex: usize, flags: LOAD_LIBRARY_FLAGS) -> Vec<u8> {
        let mut code = Vec::with_capacity(29);
        // sub rsp, 28h (shadow space, keeps 16-byte stack alignment)
        code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x28]);
        // xor edx, edx (lpFile = NULL)
        code.extend_from_slice(&[0x31, 0xD2]);
        // mov r8d, flags
        code.extend_from_slice(&[0x41, 0xB8]);
        code.extend_from_slice(&flags.to_le_bytes());
        // mov rax, load_library_ex
        code.extend_from_slice(&[0x48, 0xB8]);
        code.extend_from_slice(&(load_library_ex as u64).to_le_bytes());
        // call rax
        code.extend_from_slice(&[0xFF, 0xD0]);
        // add rsp, 28h
        code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28]);
        // ret
        code.push(0xC3);
        code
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

    /// Injects a DLL into the target process by calling `LoadLibraryExW` in a remote thread.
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

        // The loader stub below is x64 only. The architecture check above guarantees
        // that both sides match, so this only rejects non-x64 builds.
        let current_machine = process_machine(unsafe { GetCurrentProcess() });
        if current_machine != Some(IMAGE_FILE_MACHINE_AMD64) {
            return Err("DLL injection is only supported from 64-bit (x64) builds.".to_string());
        }

        let remote_load = remote_proc_address(pid, b"LoadLibraryExW\0")?;
        // Search the DLL's own folder for its dependency DLLs, then the default
        // search paths. This keeps sibling dependency DLLs loading correctly.
        let load_flags: LOAD_LIBRARY_FLAGS =
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
        let stub = x64_load_stub(remote_load, load_flags);

        let wide_path: Vec<u16> = dll
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let path_bytes = wide_path.len() * size_of::<u16>();
        let stub_offset = (path_bytes + 15) & !15;
        let mut payload = vec![0u8; stub_offset + stub.len()];
        for (index, unit) in wide_path.iter().enumerate() {
            payload[index * 2..index * 2 + 2].copy_from_slice(&unit.to_ne_bytes());
        }
        payload[stub_offset..].copy_from_slice(&stub);
        let bytes = payload.len();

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
                payload.as_ptr() as *const c_void,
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

        let start: LPTHREAD_START_ROUTINE =
            unsafe { transmute(remote as usize + stub_offset) };
        let path_ptr = remote as *mut c_void;
        let thread = OwnedHandle::new(unsafe {
            CreateRemoteThread(
                process.raw(),
                std::ptr::null(),
                0,
                start,
                path_ptr,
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
                "Timed out waiting for LoadLibraryExW. The DLL may still finish loading."
                    .to_string(),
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
                "LoadLibraryExW returned NULL. The DLL or one of its dependency DLLs could not be loaded (check the architecture and the DLL folder)."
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
