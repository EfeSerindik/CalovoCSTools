//! Native DLL inspection and injection for Windows.
//!
//! Injection is restricted exclusively to Counter-Strike 2 (`cs2.exe`). The
//! injector validates the selected DLL (extension, PE headers, machine type,
//! import table), refuses architecture mismatches, checks for dependency
//! conflicts, and then loads the DLL with `LoadLibraryExW` inside a remote
//! thread using `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`
//! so that the DLL's own dependencies resolve from the DLL directory instead of
//! accidentally binding to CS2's copies (for example `steam_api64.dll`, `tier0.dll`
//! or the VC runtime).
//!
//! Counter-Strike 2 runs in Valve's Trusted Mode, which blocks third-party
//! DLLs. This module uses only the standard `LoadLibraryExW` remote-thread stub;
//! it does not bypass Trusted Mode, VAC or any other anti-cheat protection.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Executable name of the only process Calovo can inject into.
pub const CS2_EXE_NAME: &str = "cs2.exe";

/// Returns `true` when `name` is the Counter-Strike 2 executable name.
pub fn is_cs2_process_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case(CS2_EXE_NAME)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
}

/// Result of inspecting a PE DLL file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DllInfo {
    pub path: PathBuf,
    pub machine: u16,
    pub machine_name: String,
    /// Lowercase imported module names (e.g. `kernel32.dll`, `steam_api64.dll`).
    pub imports: Vec<String>,
}

/// Details of a successful injection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectionReport {
    pub pid: u32,
    pub dll: PathBuf,
    /// Base address of the loaded module in the target process.
    pub module_base: u64,
    /// Non-fatal findings discovered before injecting.
    pub warnings: Vec<String>,
}

const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;
const IMAGE_FILE_MACHINE_ARM64EC: u16 = 0xa641;
const IMAGE_FILE_DLL: u16 = 0x2000;
const PE32_MAGIC: u16 = 0x10b;
const PE32_PLUS_MAGIC: u16 = 0x20b;

pub fn machine_name(machine: u16) -> &'static str {
    match machine {
        IMAGE_FILE_MACHINE_AMD64 => "64-bit (x64)",
        IMAGE_FILE_MACHINE_I386 => "32-bit (x86)",
        IMAGE_FILE_MACHINE_ARM64 => "ARM64",
        IMAGE_FILE_MACHINE_ARM64EC => "ARM64EC",
        _ => "unknown",
    }
}

fn is_supported_machine(machine: u16) -> bool {
    matches!(
        machine,
        IMAGE_FILE_MACHINE_I386
            | IMAGE_FILE_MACHINE_AMD64
            | IMAGE_FILE_MACHINE_ARM64
            | IMAGE_FILE_MACHINE_ARM64EC
    )
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// Returns an absolute, validated path to an existing `.dll` file.
///
/// The file must be a real Windows PE DLL image (not merely a renamed text or
/// executable file) for a supported architecture.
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
    let meta =
        std::fs::metadata(&canonical).map_err(|e| format!("Cannot read DLL file: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a file.".to_string());
    }
    let resolved = strip_verbatim_prefix(canonical);
    let pe = parse_pe(&resolved)?;
    if !pe.is_dll {
        return Err(format!(
            "Selected file is not a DLL (the PE image is marked as an executable): {}",
            resolved.display()
        ));
    }
    if !is_supported_machine(pe.machine) {
        return Err(format!(
            "Unsupported DLL architecture (PE machine 0x{:04X}): {}",
            pe.machine,
            resolved.display()
        ));
    }
    Ok(resolved)
}

/// Inspects a DLL: architecture, DLL flag and imported module names.
pub fn inspect_dll(path: &Path) -> Result<DllInfo, String> {
    let resolved = validate_dll_path(path)?;
    let pe = parse_pe(&resolved)?;
    Ok(DllInfo {
        path: resolved,
        machine: pe.machine,
        machine_name: machine_name(pe.machine).to_string(),
        imports: pe.imports,
    })
}

// ============================================================ PE parsing

struct PeInfo {
    machine: u16,
    is_dll: bool,
    imports: Vec<String>,
}

struct Section {
    va: u32,
    virtual_size: u32,
    raw_ptr: u32,
    raw_size: u32,
}

impl Section {
    fn rva_to_offset(&self, rva: u32) -> Option<u64> {
        if rva < self.va {
            return None;
        }
        let delta = rva - self.va;
        let span = self.virtual_size.max(self.raw_size);
        if delta < span && delta < self.raw_size {
            self.raw_ptr.checked_add(delta).map(u64::from)
        } else {
            None
        }
    }
}

fn read_exact_at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("Cannot read DLL: {e}"))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)
        .map_err(|_| "File is truncated or not a valid Windows PE image.".to_string())?;
    Ok(buf)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn parse_pe(path: &Path) -> Result<PeInfo, String> {
    let mut file = File::open(path).map_err(|e| format!("Cannot open DLL: {e}"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("Cannot read DLL: {e}"))?
        .len();
    if len < 64 {
        return Err("File is too small to be a Windows DLL.".to_string());
    }

    let dos = read_exact_at(&mut file, 0, 64)?;
    if &dos[0..2] != b"MZ" {
        return Err("File is not a Windows DLL (missing MZ header).".to_string());
    }
    let pe_off = u64::from(u32_at(&dos, 0x3c));
    if pe_off < 0x40 || pe_off.saturating_add(24) > len {
        return Err("File is not a valid Windows PE image (bad PE header offset).".to_string());
    }

    let coff = read_exact_at(&mut file, pe_off, 24)?;
    if &coff[0..4] != b"PE\0\0" {
        return Err("File is not a valid Windows PE image (missing PE signature).".to_string());
    }
    let machine = u16_at(&coff, 4);
    let num_sections = usize::from(u16_at(&coff, 6));
    let size_optional = u64::from(u16_at(&coff, 20));
    let is_dll = (u16_at(&coff, 22) & IMAGE_FILE_DLL) != 0;

    let optional_off = pe_off + 24;
    if size_optional < 96 || optional_off.saturating_add(size_optional) > len {
        return Err("DLL has an invalid PE optional header.".to_string());
    }
    let header_probe_len = usize::try_from(size_optional.min(4096)).unwrap_or(4096);
    let optional = read_exact_at(&mut file, optional_off, header_probe_len)?;
    let magic = u16_at(&optional, 0);
    let (dir_base, num_dirs_off) = match magic {
        PE32_MAGIC => (96usize, 92usize),
        PE32_PLUS_MAGIC => (112usize, 108usize),
        _ => return Err("DLL has an unknown PE optional header format.".to_string()),
    };

    let sections_off = optional_off + size_optional;
    if num_sections > 256 || sections_off.saturating_add((num_sections as u64) * 40) > len {
        return Err("DLL has an invalid section table.".to_string());
    }
    let mut sections = Vec::with_capacity(num_sections);
    if num_sections > 0 {
        let raw = read_exact_at(&mut file, sections_off, num_sections * 40)?;
        for index in 0..num_sections {
            let entry = &raw[index * 40..(index + 1) * 40];
            sections.push(Section {
                virtual_size: u32_at(entry, 8),
                va: u32_at(entry, 12),
                raw_size: u32_at(entry, 16),
                raw_ptr: u32_at(entry, 20),
            });
        }
    }

    let mut imports = BTreeSet::new();
    let has_import_dir = optional.len() >= dir_base + 16
        && usize::try_from(size_optional).unwrap_or(0) >= dir_base + 16;
    if has_import_dir && u32_at(&optional, num_dirs_off) > 1 {
        let import_rva = u32_at(&optional, dir_base + 8);
        let import_size = u32_at(&optional, dir_base + 12);
        if import_rva != 0 && import_size != 0 {
            for index in 0..512u32 {
                let Some(rva) = index
                    .checked_mul(20)
                    .and_then(|delta| import_rva.checked_add(delta))
                else {
                    break;
                };
                let Some(desc_offset) = sections.iter().find_map(|s| s.rva_to_offset(rva)) else {
                    break;
                };
                if desc_offset.saturating_add(20) > len {
                    break;
                }
                let desc = read_exact_at(&mut file, desc_offset, 20)?;
                if desc.iter().all(|byte| *byte == 0) {
                    break;
                }
                let name_rva = u32_at(&desc, 12);
                if name_rva == 0 {
                    continue;
                }
                let Some(name_offset) = sections.iter().find_map(|s| s.rva_to_offset(name_rva)) else {
                    continue;
                };
                if name_offset >= len {
                    continue;
                }
                let mut name = String::new();
                let mut cursor = name_offset;
                while cursor < len && name.len() < 256 {
                    let chunk_len = usize::try_from((len - cursor).min(64)).unwrap_or(64);
                    let chunk = read_exact_at(&mut file, cursor, chunk_len)?;
                    let end = chunk.iter().position(|byte| *byte == 0);
                    let slice = match end {
                        Some(e) => &chunk[..e],
                        None => &chunk[..],
                    };
                    name.push_str(&String::from_utf8_lossy(slice));
                    if end.is_some() {
                        break;
                    }
                    cursor += chunk_len as u64;
                }
                let name = name.trim().to_ascii_lowercase();
                if !name.is_empty() && !name.contains('\\') && !name.contains('/') {
                    imports.insert(name);
                }
            }
        }
    }

    Ok(PeInfo {
        machine,
        is_dll,
        imports: imports.into_iter().collect(),
    })
}

#[cfg(windows)]
mod platform {
    use super::{
        inspect_dll, is_cs2_process_name, machine_name, DllInfo, InjectionReport, ProcessInfo,
        CS2_EXE_NAME,
    };
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::mem::{size_of, transmute};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
        MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, VirtualProtectEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_EXECUTE_READ, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateRemoteThread, GetCurrentProcess, GetExitCodeThread, IsWow64Process2, OpenProcess,
        QueryFullProcessImageNameW, WaitForSingleObject, LPTHREAD_START_ROUTINE,
        PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
    };

    /// `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`.
    /// Dependencies are resolved from the DLL's own directory first, then the
    /// target application directory, System32 and other default directories.
    const LOAD_LIBRARY_SEARCH_FLAGS: u32 = 0x0000_0100 | 0x0000_1000;

    const STILL_ACTIVE: u32 = 259;

    /// RAII wrapper for a Win32 handle.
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

    /// RAII wrapper for a remote allocation in the target process. Freed on
    /// drop unless explicitly leaked after a timeout (the remote thread may
    /// still be reading its argument buffer).
    struct RemoteMemory {
        process: HANDLE,
        ptr: *mut c_void,
    }

    impl RemoteMemory {
        fn alloc(process: HANDLE, size: usize) -> Result<Self, String> {
            let ptr = unsafe {
                VirtualAllocEx(
                    process,
                    std::ptr::null(),
                    size,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_READWRITE,
                )
            };
            if ptr.is_null() {
                Err(format!("VirtualAllocEx failed: {}", last_error()))
            } else {
                Ok(Self { process, ptr })
            }
        }

        fn ptr(&self) -> *mut c_void {
            self.ptr
        }

        fn leak(mut self) {
            self.ptr = std::ptr::null_mut();
        }
    }

    impl Drop for RemoteMemory {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe {
                    VirtualFreeEx(self.process, self.ptr, 0, MEM_RELEASE);
                }
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_field(field: &[u16]) -> String {
        let end = field
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(field.len());
        String::from_utf16_lossy(&field[..end])
    }

    fn last_error() -> String {
        let code = unsafe { GetLastError() };
        std::io::Error::from_raw_os_error(code as i32).to_string()
    }

    fn process_machine(process: HANDLE) -> Option<u16> {
        let mut process_machine: u16 = 0;
        let mut native_machine: u16 = 0;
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

    fn image_from_process(process: HANDLE) -> Option<PathBuf> {
        let mut buffer = vec![0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) };
        if ok == 0 || size == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(
            &buffer[..size as usize],
        )))
    }

    fn process_image(pid: u32) -> Option<PathBuf> {
        let process = OwnedHandle::new(unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
        })?;
        image_from_process(process.raw())
    }

    /// Lists running Counter-Strike 2 (`cs2.exe`) processes, sorted by PID.
    pub fn list_processes() -> Result<Vec<ProcessInfo>, String> {
        let snapshot =
            OwnedHandle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
                .ok_or_else(|| format!("CreateToolhelp32Snapshot failed: {}", last_error()))?;

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut processes = Vec::new();
        let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
        while more != 0 {
            let name = wide_field(&entry.szExeFile);
            if entry.th32ProcessID != 0 && is_cs2_process_name(&name) {
                processes.push(ProcessInfo {
                    pid: entry.th32ProcessID,
                    name: CS2_EXE_NAME.to_string(),
                });
            }
            more = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
        }
        processes.sort_by_key(|a| a.pid);
        Ok(processes)
    }

    fn loaded_modules(pid: u32) -> Result<Vec<(String, PathBuf)>, String> {
        let snapshot = OwnedHandle::new(unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
        })
        .ok_or_else(|| format!("CreateToolhelp32Snapshot(modules) failed: {}", last_error()))?;
        let mut entry = MODULEENTRY32W {
            dwSize: size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut modules = Vec::new();
        let mut more = unsafe { Module32FirstW(snapshot.raw(), &mut entry) };
        while more != 0 {
            let module = wide_field(&entry.szModule).to_ascii_lowercase();
            let path = wide_field(&entry.szExePath);
            if !module.is_empty() {
                modules.push((module, PathBuf::from(path)));
            }
            more = unsafe { Module32NextW(snapshot.raw(), &mut entry) };
        }
        Ok(modules)
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a
                .to_string_lossy()
                .eq_ignore_ascii_case(&b.to_string_lossy()),
            _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
        }
    }

    /// Checks imports against the DLL directory, the target's loaded modules
    /// and the system directories. Returns fatal conflict errors or warnings.
    fn check_dependencies(
        pid: u32,
        dll: &DllInfo,
        target_image: Option<&Path>,
    ) -> Result<Vec<String>, String> {
        let mut warnings = Vec::new();
        let modules = loaded_modules(pid).unwrap_or_default();
        let loaded: HashMap<String, PathBuf> = modules.into_iter().collect();
        let dll_dir = dll.path.parent().unwrap_or_else(|| Path::new("."));

        if let Some(dll_name) = dll.path.file_name().and_then(|n| n.to_str()) {
            if let Some(loaded_path) = loaded.get(&dll_name.to_ascii_lowercase()) {
                if same_path(loaded_path, &dll.path) {
                    warnings.push(format!(
                        "'{dll_name}' is already loaded in the target process; LoadLibraryEx will return the existing module without running DllMain again."
                    ));
                }
            }
        }

        let system32 = std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32"));
        let app_dir = target_image.and_then(|image| image.parent().map(Path::to_path_buf));
        let mut conflicts: Vec<String> = Vec::new();

        for import in &dll.imports {
            if import.starts_with("api-ms-win-") || import.starts_with("ext-ms-win-") {
                continue;
            }
            let sibling = dll_dir.join(import);
            if sibling.is_file() {
                if let Some(loaded_path) = loaded.get(import) {
                    if !same_path(loaded_path, &sibling) {
                        conflicts.push(format!(
                            "{import} (target already has {} from {})",
                            import,
                            loaded_path.display()
                        ));
                    }
                }
                continue;
            }
            if loaded.contains_key(import) {
                continue;
            }
            let in_system = system32
                .as_ref()
                .is_some_and(|dir| dir.join(import).is_file());
            let in_app = app_dir
                .as_ref()
                .is_some_and(|dir| dir.join(import).is_file());
            if !in_system && !in_app {
                warnings.push(format!(
                    "Dependency '{import}' was not found next to the DLL, in System32, in the target folder, or already loaded in the target. Loading will likely fail with Win32 error 126 (module not found)."
                ));
            }
        }

        if !conflicts.is_empty() {
            return Err(format!(
                "Dependency conflict: the target process already has a different copy of {} loaded. Windows binds imports to the already-loaded module, so the injected DLL would call into the target's version (for example CS2's own steam_api64.dll or tier0.dll) and can crash the process. Give the DLL's private dependencies unique names or remove the bundled copies.",
                conflicts.join("; ")
            ));
        }
        Ok(warnings)
    }

    #[cfg(target_arch = "x86_64")]
    fn build_stub(
        load_library_ex: u64,
        get_last_error: u64,
        flags: u32,
        stub_va: u64,
        result_va: u64,
    ) -> Result<Vec<u8>, String> {
        let mut code: Vec<u8> = Vec::with_capacity(64);
        // sub rsp, 0x28 (shadow space + 16-byte stack alignment)
        code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x28]);
        // xor edx, edx (hFile = NULL)
        code.extend_from_slice(&[0x31, 0xD2]);
        // mov r8d, flags
        code.extend_from_slice(&[0x41, 0xB8]);
        code.extend_from_slice(&flags.to_le_bytes());
        // mov rax, LoadLibraryExW; call rax
        code.extend_from_slice(&[0x48, 0xB8]);
        code.extend_from_slice(&load_library_ex.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0]);
        // mov [rip + disp], rax  (store HMODULE at result_va)
        let next_ip = stub_va + code.len() as u64 + 7;
        let disp = (result_va as i64) - (next_ip as i64);
        code.extend_from_slice(&[0x48, 0x89, 0x05]);
        code.extend_from_slice(&(disp as i32).to_le_bytes());
        // test rax, rax
        code.extend_from_slice(&[0x48, 0x85, 0xC0]);
        // jne done (patched below)
        let jnz_pos = code.len();
        code.extend_from_slice(&[0x75, 0x00]);
        // mov rax, GetLastError; call rax
        code.extend_from_slice(&[0x48, 0xB8]);
        code.extend_from_slice(&get_last_error.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0]);
        // mov [rip + disp], eax  (store error at result_va + 8)
        let next_ip = stub_va + code.len() as u64 + 6;
        let disp = ((result_va + 8) as i64) - (next_ip as i64);
        code.extend_from_slice(&[0x89, 0x05]);
        code.extend_from_slice(&(disp as i32).to_le_bytes());
        let done_pos = code.len();
        let rel = done_pos - (jnz_pos + 2);
        if rel > i8::MAX as usize {
            return Err("Internal error: remote stub jump out of range.".to_string());
        }
        code[jnz_pos + 1] = rel as u8;
        // add rsp, 0x28; ret
        code.extend_from_slice(&[0x48, 0x83, 0xC4, 0x28, 0xC3]);
        Ok(code)
    }

    #[cfg(target_arch = "x86")]
    fn build_stub(
        load_library_ex: u64,
        get_last_error: u64,
        flags: u32,
        _stub_va: u64,
        result_va: u64,
    ) -> Result<Vec<u8>, String> {
        let mut code: Vec<u8> = Vec::with_capacity(48);
        // push flags
        code.push(0x68);
        code.extend_from_slice(&flags.to_le_bytes());
        // push 0 (hFile)
        code.extend_from_slice(&[0x6A, 0x00]);
        // push dword ptr [esp + 12] (original lpParameter = path)
        code.extend_from_slice(&[0xFF, 0x74, 0x24, 0x0C]);
        // mov eax, LoadLibraryExW; call eax
        code.push(0xB8);
        code.extend_from_slice(&(load_library_ex as u32).to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0]);
        // mov [result_va], eax
        code.push(0xA3);
        code.extend_from_slice(&(result_va as u32).to_le_bytes());
        // test eax, eax
        code.extend_from_slice(&[0x85, 0xC0]);
        // jne done (patched below)
        let jnz_pos = code.len();
        code.extend_from_slice(&[0x75, 0x00]);
        // mov eax, GetLastError; call eax
        code.push(0xB8);
        code.extend_from_slice(&(get_last_error as u32).to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xD0]);
        // mov [result_va + 8], eax
        code.push(0xA3);
        code.extend_from_slice(&((result_va + 8) as u32).to_le_bytes());
        let done_pos = code.len();
        let rel = done_pos - (jnz_pos + 2);
        if rel > i8::MAX as usize {
            return Err("Internal error: remote stub jump out of range.".to_string());
        }
        code[jnz_pos + 1] = rel as u8;
        // xor eax, eax; ret 4
        code.extend_from_slice(&[0x31, 0xC0, 0xC2, 0x04, 0x00]);
        Ok(code)
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    fn build_stub(
        _load_library_ex: u64,
        _get_last_error: u64,
        _flags: u32,
        _stub_va: u64,
        _result_va: u64,
    ) -> Result<Vec<u8>, String> {
        Err("Remote-thread injection is only implemented for x64 and x86 injectors.".to_string())
    }

    /// Injects a DLL into the running Counter-Strike 2 (`cs2.exe`) process using
    /// `LoadLibraryExW` in a remote thread, with the DLL's own directory on the
    /// dependency search path. Non-CS2 processes are always rejected.
    pub fn inject_dll(pid: u32, dll_path: &Path) -> Result<InjectionReport, String> {
        let dll = inspect_dll(dll_path)?;
        if pid == 0 {
            return Err("Select a running Counter-Strike 2 (cs2.exe) process.".to_string());
        }

        let target_image = match process_image(pid) {
            Some(image) => image,
            None => {
                return Err(format!(
                    "Could not inspect process {pid} (it may have exited or be protected). Calovo only injects into Counter-Strike 2 ({CS2_EXE_NAME}); start CS2 and refresh the process list."
                ));
            }
        };
        let target_name = target_image
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !is_cs2_process_name(target_name) {
            let shown = if target_name.trim().is_empty() {
                format!("PID {pid}")
            } else {
                format!("'{target_name}' (PID {pid})")
            };
            return Err(format!(
                "Calovo only injects into Counter-Strike 2 ({CS2_EXE_NAME}). The selected target {shown} is not CS2."
            ));
        }

        let access = PROCESS_CREATE_THREAD
            | PROCESS_QUERY_INFORMATION
            | PROCESS_QUERY_LIMITED_INFORMATION
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_VM_READ;
        let process = OwnedHandle::new(unsafe { OpenProcess(access, 0, pid) }).ok_or_else(|| {
            format!(
                "Cannot open process {pid} ({}). Try running as administrator, and check that the process is not protected.",
                last_error()
            )
        })?;

        // Verify that target, DLL and this injector all use the same architecture.
        let host_machine = process_machine(unsafe { GetCurrentProcess() });
        let target_machine = process_machine(process.raw()).ok_or_else(|| {
            "Could not determine the target process architecture.".to_string()
        })?;
        if let Some(host) = host_machine {
            if host != target_machine {
                return Err(format!(
                    "Architecture mismatch: target process is {}, but Calovo is {}. Use a matching build of Calovo.",
                    machine_name(target_machine),
                    machine_name(host)
                ));
            }
        }
        if dll.machine != target_machine {
            return Err(format!(
                "Architecture mismatch: '{}' is {}, but the target process is {}. Build the DLL for the target architecture.",
                dll.path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("DLL"),
                dll.machine_name,
                machine_name(target_machine)
            ));
        }

        let warnings = check_dependencies(pid, &dll, Some(target_image.as_path()))?;

        let kernel32 = wide("kernel32.dll");
        let module = unsafe { GetModuleHandleW(kernel32.as_ptr()) };
        if module.is_null() {
            return Err("Cannot resolve kernel32.dll.".to_string());
        }
        let load_library_ex =
            unsafe { GetProcAddress(module, c"LoadLibraryExW".as_ptr() as *const u8) }
                .ok_or_else(|| "Cannot resolve LoadLibraryExW.".to_string())?;
        let get_last_error =
            unsafe { GetProcAddress(module, c"GetLastError".as_ptr() as *const u8) }
                .ok_or_else(|| "Cannot resolve GetLastError.".to_string())?;

        let wide_path: Vec<u16> = dll
            .path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let path_bytes = wide_path.len() * size_of::<u16>();
        let result_offset = (path_bytes + 15) & !15;
        let stub_offset = result_offset + 16;
        // Reserve enough room for the longest stub variant.
        let alloc_size = stub_offset + 256;

        let remote = RemoteMemory::alloc(process.raw(), alloc_size)?;
        let remote_base = remote.ptr() as usize;
        let stub_va = (remote_base + stub_offset) as u64;
        let result_va = (remote_base + result_offset) as u64;
        let stub = build_stub(
            load_library_ex as usize as u64,
            get_last_error as usize as u64,
            LOAD_LIBRARY_SEARCH_FLAGS,
            stub_va,
            result_va,
        )?;

        let mut payload = vec![0u8; alloc_size];
        let raw_path: &[u8] =
            unsafe { std::slice::from_raw_parts(wide_path.as_ptr() as *const u8, path_bytes) };
        payload[..path_bytes].copy_from_slice(raw_path);
        payload[stub_offset..stub_offset + stub.len()].copy_from_slice(&stub);

        let mut written = 0usize;
        let write_ok = unsafe {
            WriteProcessMemory(
                process.raw(),
                remote.ptr(),
                payload.as_ptr() as *const c_void,
                payload.len(),
                &mut written,
            )
        };
        if write_ok == 0 || written != payload.len() {
            return Err(format!("WriteProcessMemory failed: {}", last_error()));
        }

        // Make the stub executable (W^X) while keeping the path/result writable.
        let mut old_protect: u32 = 0;
        let protect_ok = unsafe {
            VirtualProtectEx(
                process.raw(),
                remote_base.wrapping_add(stub_offset) as *const c_void,
                stub.len(),
                PAGE_EXECUTE_READ,
                &mut old_protect,
            )
        };
        if protect_ok == 0 {
            return Err(format!(
                "VirtualProtectEx (make stub executable) failed: {}",
                last_error()
            ));
        }

        let start: LPTHREAD_START_ROUTINE = unsafe { transmute(stub_va as usize) };
        let thread = OwnedHandle::new(unsafe {
            CreateRemoteThread(
                process.raw(),
                std::ptr::null(),
                0,
                start,
                remote.ptr(),
                0,
                std::ptr::null_mut(),
            )
        });
        let Some(thread) = thread else {
            return Err(format!("CreateRemoteThread failed: {}", last_error()));
        };

        let wait = unsafe { WaitForSingleObject(thread.raw(), 10_000) };
        if wait == WAIT_TIMEOUT {
            // The remote thread may still be reading the path or about to write
            // the result, so intentionally keep the allocation alive.
            remote.leak();
            return Err(format!(
                "Timed out after 10 seconds waiting for LoadLibraryExW in PID {pid}. The target may be deadlocked inside DllMain or busy at a loader lock. The DLL may still finish loading."
            ));
        }
        if wait != WAIT_OBJECT_0 {
            remote.leak();
            return Err(format!(
                "Waiting for the remote thread failed: {}",
                last_error()
            ));
        }

        let mut result = [0u8; 16];
        let mut read = 0usize;
        let read_ok = unsafe {
            ReadProcessMemory(
                process.raw(),
                remote_base.wrapping_add(result_offset) as *const c_void,
                result.as_mut_ptr() as *mut c_void,
                result.len(),
                &mut read,
            )
        };
        let mut exit_code: u32 = 0;
        let code_ok = unsafe { GetExitCodeThread(thread.raw(), &mut exit_code) };
        drop(thread);

        let module_base = if read_ok != 0 && read == result.len() {
            u64::from_le_bytes(result[0..8].try_into().unwrap_or([0; 8]))
        } else if code_ok != 0 && exit_code != 0 && exit_code != STILL_ACTIVE {
            u64::from(exit_code)
        } else {
            0
        };
        let load_error = if read_ok != 0 && read == result.len() {
            u32::from_le_bytes(result[8..12].try_into().unwrap_or([0; 4]))
        } else {
            0
        };

        if module_base == 0 {
            let hint = match load_error {
                126 => " A required dependency DLL could not be found. Place dependencies next to the DLL; the DLL's own folder is searched first.",
                193 => " The DLL is not a valid image for the target architecture (ERROR_BAD_EXE_FORMAT).",
                1114 => " DllMain failed during process attach (ERROR_DLL_INIT_FAILED). Avoid creating threads, loading DLLs or calling into the target from DllMain.",
                5 => " Access denied while loading the DLL.",
                50 => " The request is not supported by the target process.",
                _ => "",
            };
            let os_text = if load_error != 0 {
                std::io::Error::from_raw_os_error(load_error as i32).to_string()
            } else if code_ok == 0 {
                last_error()
            } else {
                "unknown error".to_string()
            };
            return Err(format!(
                "LoadLibraryExW failed in the target process: {os_text} (Win32 error {load_error}).{hint} Check that the DLL and all of its dependencies are valid and match the target."
            ));
        }

        Ok(InjectionReport {
            pid,
            dll: dll.path,
            module_base,
            warnings,
        })
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{InjectionReport, ProcessInfo};
    use std::path::Path;

    pub fn list_processes() -> Result<Vec<ProcessInfo>, String> {
        Err("DLL injection is only supported on Windows.".to_string())
    }

    pub fn inject_dll(_pid: u32, _dll_path: &Path) -> Result<InjectionReport, String> {
        Err("DLL injection is only supported on Windows.".to_string())
    }
}

pub use platform::{inject_dll, list_processes};

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a tiny synthetic PE image (no real code) with the given machine
    /// type, DLL flag and import module names.
    fn minimal_pe(machine: u16, is_dll: bool, imports: &[&str]) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x800];
        bytes[0..2].copy_from_slice(b"MZ");
        let pe_off = 0x40usize;
        bytes[0x3c..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
        bytes[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        bytes[pe_off + 4..pe_off + 6].copy_from_slice(&machine.to_le_bytes());
        bytes[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes()); // one section
        let opt_size = 0xE0u16;
        bytes[pe_off + 20..pe_off + 22].copy_from_slice(&opt_size.to_le_bytes());
        let characteristics: u16 = 0x0002 | if is_dll { 0x2000 } else { 0 };
        bytes[pe_off + 22..pe_off + 24].copy_from_slice(&characteristics.to_le_bytes());

        let opt = pe_off + 24;
        bytes[opt..opt + 2].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
        bytes[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        let import_rva = 0x1000u32;
        let descriptor_bytes = ((imports.len() + 1) * 20) as u32;
        bytes[opt + 112 + 8..opt + 112 + 12].copy_from_slice(&import_rva.to_le_bytes());
        bytes[opt + 112 + 12..opt + 112 + 16].copy_from_slice(&descriptor_bytes.to_le_bytes());

        let section = opt + opt_size as usize;
        bytes[section..section + 6].copy_from_slice(b".rdata");
        bytes[section + 8..section + 12].copy_from_slice(&0x200u32.to_le_bytes()); // virtual size
        bytes[section + 12..section + 16].copy_from_slice(&import_rva.to_le_bytes()); // VA
        bytes[section + 16..section + 20].copy_from_slice(&0x200u32.to_le_bytes()); // raw size
        bytes[section + 20..section + 24].copy_from_slice(&0x400u32.to_le_bytes()); // raw ptr

        for (index, import) in imports.iter().enumerate() {
            let desc = 0x400 + index * 20;
            let name_rva = 0x1100 + (index as u32) * 32;
            bytes[desc + 12..desc + 16].copy_from_slice(&name_rva.to_le_bytes());
            let name_off = 0x400 + (0x1100 - 0x1000) as usize + index * 32;
            bytes[name_off..name_off + import.len()].copy_from_slice(import.as_bytes());
        }
        bytes
    }

    /// Writable scratch directory inside the build output. Using the system
    /// temp directory fails in some sandboxed test runners.
    fn scratch_dir() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-scratch");
        std::fs::create_dir_all(&dir).expect("create test scratch directory");
        dir
    }

    fn temp_path(file_name: &str) -> PathBuf {
        scratch_dir().join(format!("{}_{}", std::process::id(), file_name))
    }

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path = temp_path(&format!("{name}.dll"));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn only_dll_extension_is_accepted() {
        assert!(validate_dll_path(Path::new("module.exe")).is_err());
        assert!(validate_dll_path(Path::new("readme.txt")).is_err());
        assert!(validate_dll_path(Path::new("no_extension")).is_err());
        let missing = temp_path("missing_inject_test.dll");
        let _ = std::fs::remove_file(&missing);
        assert!(validate_dll_path(&missing).is_err());
    }

    #[test]
    fn accepts_existing_dll_file() {
        let path = temp_path("existing.DLL");
        std::fs::write(&path, minimal_pe(IMAGE_FILE_MACHINE_AMD64, true, &[])).unwrap();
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

    #[test]
    fn rejects_non_pe_and_exe_images() {
        let garbage = temp_file("garbage", &[b'X'; 128]);
        assert!(validate_dll_path(&garbage).unwrap_err().contains("MZ"));
        let _ = std::fs::remove_file(&garbage);

        let exe = temp_file("renamed_exe", &minimal_pe(IMAGE_FILE_MACHINE_AMD64, false, &[]));
        assert!(validate_dll_path(&exe).unwrap_err().contains("not marked as a DLL") || validate_dll_path(&exe).unwrap_err().contains("not a DLL"));
        let _ = std::fs::remove_file(&exe);
    }

    #[test]
    fn inspects_machine_and_imports() {
        let path = temp_file(
            "imports",
            &minimal_pe(
                IMAGE_FILE_MACHINE_AMD64,
                true,
                &["KERNEL32.dll", "steam_api64.dll", "KERNEL32.dll"],
            ),
        );
        let info = inspect_dll(&path).unwrap();
        assert_eq!(info.machine, IMAGE_FILE_MACHINE_AMD64);
        assert_eq!(info.machine_name, "64-bit (x64)");
        assert_eq!(
            info.imports,
            vec!["kernel32.dll".to_string(), "steam_api64.dll".to_string()]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn only_cs2_executable_name_is_recognised() {
        assert!(is_cs2_process_name("cs2.exe"));
        assert!(is_cs2_process_name("CS2.EXE"));
        assert!(is_cs2_process_name("  Cs2.exe  "));
        assert!(!is_cs2_process_name("cs2.exe.bak"));
        assert!(!is_cs2_process_name("csgo.exe"));
        assert!(!is_cs2_process_name("notepad.exe"));
        assert!(!is_cs2_process_name(""));
    }

    #[cfg(windows)]
    #[test]
    fn injection_rejects_non_cs2_processes() {
        let path = temp_file(
            "non_cs2_target",
            &minimal_pe(IMAGE_FILE_MACHINE_AMD64, true, &[]),
        );
        let err = inject_dll(std::process::id(), &path).unwrap_err();
        assert!(err.contains(CS2_EXE_NAME), "unexpected error: {err}");
        assert!(err.contains("only injects"), "unexpected error: {err}");
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(windows)]
    #[test]
    fn listed_processes_are_cs2_only() {
        let processes = list_processes().expect("snapshot process list");
        assert!(processes
            .iter()
            .all(|process| is_cs2_process_name(&process.name)));
        assert!(processes.windows(2).all(|pair| pair[0].pid <= pair[1].pid));
    }
}
