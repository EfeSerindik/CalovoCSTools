#[derive(Clone)]
struct ManualPeSection {
    va: u32,
    vsize: u32,
    raw_ptr: u32,
    raw_size: u32,
    characteristics: u32,
}

#[derive(Clone)]
struct ManualPeImage {
    machine: u16,
    image_base: u64,
    size_of_image: usize,
    size_of_headers: usize,
    entry_point: u32,
    sections: Vec<ManualPeSection>,
    reloc_rva: u32,
    reloc_size: u32,
    import_rva: u32,
    import_size: u32,
    is_dll: bool,
}

fn parse_manual_pe(bytes: &[u8]) -> Result<ManualPeImage, String> {
    if bytes.len() < 64 {
        return Err("File is too small to be a Windows DLL.".to_string());
    }
    if &bytes[0..2] != b"MZ" {
        return Err("File is not a Windows DLL (missing MZ header).".to_string());
    }
    let pe_off = super::u32_at(bytes, 0x3c) as usize;
    if pe_off + 24 > bytes.len() {
        return Err("Bad PE header offset.".to_string());
    }
    if &bytes[pe_off..pe_off + 4] != b"PE\0\0" {
        return Err("Missing PE signature.".to_string());
    }
    let machine = super::u16_at(bytes, pe_off + 4);
    let num_sections = super::u16_at(bytes, pe_off + 6) as usize;
    let size_optional = super::u16_at(bytes, pe_off + 20) as usize;
    let is_dll = (super::u16_at(bytes, pe_off + 22) & 0x2000) != 0;
    let opt = pe_off + 24;
    if opt + size_optional > bytes.len() {
        return Err("Bad optional header.".to_string());
    }
    let magic = super::u16_at(bytes, opt);
    if magic != 0x20b {
        return Err("Manual map requires a 64-bit (PE32+) DLL.".to_string());
    }
    let entry_point = super::u32_at(bytes, opt + 16);
    let image_base = u64::from_le_bytes(bytes[opt + 24..opt + 32].try_into().unwrap());
    let size_of_image = super::u32_at(bytes, opt + 56) as usize;
    let size_of_headers = super::u32_at(bytes, opt + 60) as usize;
    let num_dirs = super::u32_at(bytes, opt + 108) as usize;
    let reloc_rva = if num_dirs > 5 { super::u32_at(bytes, opt + 112 + 5 * 8) } else { 0 };
    let reloc_size = if num_dirs > 5 { super::u32_at(bytes, opt + 112 + 5 * 8 + 4) } else { 0 };
    let import_rva = if num_dirs > 1 { super::u32_at(bytes, opt + 112 + 1 * 8) } else { 0 };
    let import_size = if num_dirs > 1 { super::u32_at(bytes, opt + 112 + 1 * 8 + 4) } else { 0 };

    let sections_off = opt + size_optional;
    if sections_off + num_sections * 40 > bytes.len() {
        return Err("Bad section table.".to_string());
    }
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let sh = sections_off + i * 40;
        sections.push(ManualPeSection {
            vsize: super::u32_at(bytes, sh + 8),
            va: super::u32_at(bytes, sh + 12),
            raw_size: super::u32_at(bytes, sh + 16),
            raw_ptr: super::u32_at(bytes, sh + 20),
            characteristics: super::u32_at(bytes, sh + 36),
        });
    }

    Ok(ManualPeImage {
        machine,
        image_base,
        size_of_image,
        size_of_headers,
        entry_point,
        sections,
        reloc_rva,
        reloc_size,
        import_rva,
        import_size,
        is_dll,
    })
}

fn rva_to_offset_pe(image: &ManualPeImage, bytes: &[u8], rva: u32) -> Option<usize> {
    for sec in &image.sections {
        if rva >= sec.va && rva < sec.va + sec.vsize.max(sec.raw_size) {
            let delta = rva - sec.va;
            if delta < sec.raw_size {
                return Some(sec.raw_ptr as usize + delta as usize);
            }
        }
    }
    if rva < image.size_of_headers as u32 {
        return Some(rva as usize);
    }
    None
}

fn read_remote(process: HANDLE, addr: usize, size: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; size];
    let mut read = 0usize;
    let ok = unsafe {
        ReadProcessMemory(process, addr as *const c_void, buf.as_mut_ptr() as *mut c_void, size, &mut read)
    };
    if ok == 0 || read != size {
        return Err(format!("ReadProcessMemory failed: {}", last_error()));
    }
    Ok(buf)
}

fn write_remote(process: HANDLE, addr: usize, data: &[u8]) -> Result<(), String> {
    let mut written = 0usize;
    let ok = unsafe {
        WriteProcessMemory(process, addr as *const c_void, data.as_ptr() as *const c_void, data.len(), &mut written)
    };
    if ok == 0 || written != data.len() {
        return Err(format!("WriteProcessMemory failed: {}", last_error()));
    }
    Ok(())
}

fn protect_remote(process: HANDLE, addr: usize, size: usize, protect: u32) -> Result<(), String> {
    let mut old: u32 = 0;
    let ok = unsafe {
        VirtualProtectEx(process, addr as *const c_void, size, protect, &mut old)
    };
    if ok == 0 {
        return Err(format!("VirtualProtectEx failed: {}", last_error()));
    }
    Ok(())
}

pub fn manual_map_dll(pid: u32, dll_path: &Path) -> Result<InjectionReport, String> {
    let dll = inspect_dll(dll_path)?;
    if pid == 0 {
        return Err("Select a running Counter-Strike 2 (cs2.exe) process.".to_string());
    }
    let target_image = process_image(pid).ok_or_else(|| {
        format!("Could not inspect process {pid}.")
    })?;
    let target_name = target_image.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !is_cs2_process_name(target_name) {
        return Err(format!("Calovo only injects into Counter-Strike 2 ({CS2_EXE_NAME})."));
    }
    let access = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION
        | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ;
    let process = OwnedHandle::new(unsafe { OpenProcess(access, 0, pid) })
        .ok_or_else(|| format!("Cannot open process {pid}: {}", last_error()))?;

    let host_machine = process_machine(unsafe { GetCurrentProcess() });
    let target_machine = process_machine(process.raw()).ok_or_else(|| "Could not determine target architecture.".to_string())?;
    if let Some(host) = host_machine {
        if host != target_machine {
            return Err(format!("Architecture mismatch: target is {}, Calovo is {}.", machine_name(target_machine), machine_name(host)));
        }
    }
    if dll.machine != target_machine {
        return Err(format!("Architecture mismatch: DLL is {}, target is {}.", dll.machine_name, machine_name(target_machine)));
    }
    if target_machine != super::IMAGE_FILE_MACHINE_AMD64 {
        return Err("Manual map is only supported for 64-bit (x64) targets.".to_string());
    }

    let warnings = check_dependencies(pid, &dll, Some(target_image.as_path()))?;

    let file_bytes = std::fs::read(&dll.path).map_err(|e| format!("Cannot read DLL: {e}"))?;
    let image = parse_manual_pe(&file_bytes)?;
    if !image.is_dll {
        return Err("Selected file is not a DLL.".to_string());
    }
    if image.machine != target_machine {
        return Err("DLL architecture does not match target.".to_string());
    }
    if image.size_of_image == 0 {
        return Err("Invalid PE image size.".to_string());
    }

    let remote_base = RemoteMemory::alloc(process.raw(), image.size_of_image)?.ptr() as usize;

    let hdr_len = image.size_of_headers.min(file_bytes.len());
    write_remote(process.raw(), remote_base, &file_bytes[..hdr_len])?;

    for sec in &image.sections {
        if sec.raw_size == 0 {
            continue;
        }
        let start = sec.raw_ptr as usize;
        let end = start.saturating_add(sec.raw_size as usize);
        if end > file_bytes.len() {
            continue;
        }
        let data = &file_bytes[start..end];
        write_remote(process.raw(), remote_base + sec.va as usize, data)?;
    }

    let delta = remote_base as i64 - image.image_base as i64;

    if delta != 0 && image.reloc_size > 0 && image.reloc_rva != 0 {
        let mut cursor = image.reloc_rva as usize;
        let reloc_end = cursor + image.reloc_size as usize;
        while cursor < reloc_end {
            let block_base_remote = remote_base + cursor;
            let header = read_remote(process.raw(), block_base_remote, 8)?;
            let block_rva = u32::from_le_bytes(header[0..4].try_into().unwrap());
            let block_size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
            if block_size < 8 {
                break;
            }
            let num_entries = (block_size - 8) / 2;
            let entries_bytes = read_remote(process.raw(), block_base_remote + 8, num_entries * 2)?;
            for i in 0..num_entries {
                let entry = u16::from_le_bytes(entries_bytes[i * 2..i * 2 + 2].try_into().unwrap());
                let typ = (entry >> 12) as u32;
                let off = (entry & 0x0FFF) as usize;
                if typ == 0 {
                    continue;
                }
                if typ == 10 {
                    let addr = remote_base + block_rva as usize + off;
                    let mut val_bytes = read_remote(process.raw(), addr, 8)?;
                    let mut val = u64::from_le_bytes(val_bytes.as_slice().try_into().unwrap());
                    val = (val as i64 + delta) as u64;
                    val_bytes = val.to_le_bytes().to_vec();
                    write_remote(process.raw(), addr, &val_bytes)?;
                } else if typ == 3 {
                    let addr = remote_base + block_rva as usize + off;
                    let mut val_bytes = read_remote(process.raw(), addr, 4)?;
                    let val = u32::from_le_bytes(val_bytes.as_slice().try_into().unwrap());
                    let new_val = (val as i64 + delta) as u32;
                    write_remote(process.raw(), addr, &new_val.to_le_bytes())?;
                }
            }
            cursor += block_size;
        }
    }

    if image.import_size > 0 && image.import_rva != 0 {
        let mut cursor = image.import_rva as usize;
        let import_end = cursor + image.import_size as usize;
        while cursor < import_end {
            let desc_off_file = match rva_to_offset_pe(&image, &file_bytes, cursor as u32) {
                Some(o) => o,
                None => break,
            };
            if desc_off_file + 20 > file_bytes.len() {
                break;
            }
            let oft = u32::from_le_bytes(file_bytes[desc_off_file..desc_off_file + 4].try_into().unwrap());
            let name_rva = u32::from_le_bytes(file_bytes[desc_off_file + 12..desc_off_file + 16].try_into().unwrap());
            let ft = u32::from_le_bytes(file_bytes[desc_off_file + 16..desc_off_file + 20].try_into().unwrap());
            if name_rva == 0 && ft == 0 && oft == 0 {
                break;
            }
            if name_rva == 0 {
                cursor += 20;
                continue;
            }
            let name_off = match rva_to_offset_pe(&image, &file_bytes, name_rva) {
                Some(o) => o,
                None => { cursor += 20; continue; }
            };
            let mut dep_name = String::new();
            let mut i = name_off;
            while i < file_bytes.len() && file_bytes[i] != 0 {
                dep_name.push(file_bytes[i] as char);
                i += 1;
            }
            if dep_name.is_empty() {
                cursor += 20;
                continue;
            }

            let dep_wide: Vec<u16> = dep_name.encode_utf16().chain(std::iter::once(0)).collect();
            let host_mod = unsafe { GetModuleHandleW(dep_wide.as_ptr()) };
            let host_mod = if host_mod.is_null() {
                let sibling = dll.path.parent().map(|p| p.join(&dep_name));
                if let Some(sp) = sibling {
                    if sp.is_file() {
                        let w: Vec<u16> = sp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                        unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(w.as_ptr()) }
                    } else {
                        unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(dep_wide.as_ptr()) }
                    }
                } else {
                    unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(dep_wide.as_ptr()) }
                }
            } else {
                host_mod
            };
            if host_mod.is_null() {
                return Err(format!("Could not load dependency '{dep_name}' in injector process."));
            }
            let host_base = host_mod as usize;

            let target_base = {
                let dep_path = dll.path.parent().unwrap_or(Path::new(".")).join(&dep_name);
                if dep_path.is_file() {
                    remote_load_library(process.raw(), &dep_path)?
                } else {
                    remote_load_library(process.raw(), Path::new(&dep_name))?
                }
            };

            let thunk_rva = if oft != 0 { oft } else { ft };
            if thunk_rva != 0 {
                let mut i = 0usize;
                loop {
                    let thunk_file_off = match rva_to_offset_pe(&image, &file_bytes, thunk_rva + (i as u32) * 8) {
                        Some(o) => o,
                        None => break,
                    };
                    if thunk_file_off + 8 > file_bytes.len() {
                        break;
                    }
                    let entry = u64::from_le_bytes(file_bytes[thunk_file_off..thunk_file_off + 8].try_into().unwrap());
                    if entry == 0 {
                        break;
                    }
                    let resolved: usize = if entry & (1u64 << 63) != 0 {
                        let ordinal = (entry & 0xFFFF) as u16;
                        let proc = unsafe { GetProcAddress(host_mod, ordinal as usize as *const u8) };
                        let proc = match proc {
                            Some(p) => p,
                            None => return Err(format!("Could not resolve ordinal {ordinal} in '{dep_name}'.")),
                        };
                        let rva_func = proc as usize - host_base;
                        target_base as usize + rva_func
                    } else {
                        let name_rva_imp = entry as u32;
                        let name_off_imp = match rva_to_offset_pe(&image, &file_bytes, name_rva_imp) {
                            Some(o) => o + 2,
                            None => { i += 1; continue; }
                        };
                        let mut func_name = String::new();
                        let mut j = name_off_imp;
                        while j < file_bytes.len() && file_bytes[j] != 0 {
                            func_name.push(file_bytes[j] as char);
                            j += 1;
                        }
                        let func_cstr = std::ffi::CString::new(func_name.clone()).unwrap_or_default();
                        let proc = unsafe { GetProcAddress(host_mod, func_cstr.as_ptr() as *const u8) };
                        let proc = match proc {
                            Some(p) => p,
                            None => return Err(format!("Could not resolve '{func_name}' in '{dep_name}'.")),
                        };
                        let rva_func = proc as usize - host_base;
                        target_base as usize + rva_func
                    };
                    let iat_rva = ft + (i as u32) * 8;
                    let iat_remote = remote_base + iat_rva as usize;
                    write_remote(process.raw(), iat_remote, &resolved.to_le_bytes())?;
                    i += 1;
                }
            }
            cursor += 20;
        }
    }

    for sec in &image.sections {
        if sec.vsize == 0 {
            continue;
        }
        let mut protect = PAGE_READONLY;
        let exec = (sec.characteristics & 0x20000000) != 0;
        let read = (sec.characteristics & 0x40000000) != 0;
        let write = (sec.characteristics & 0x80000000) != 0;
        protect = if exec {
            if write { PAGE_EXECUTE_READWRITE } else if read { PAGE_EXECUTE_READ } else { PAGE_EXECUTE }
        } else if write {
            if read { PAGE_READWRITE } else { PAGE_WRITECOPY }
        } else if read {
            PAGE_READONLY
        } else {
            PAGE_NOACCESS
        };
        let size = sec.vsize as usize;
        if size > 0 {
            let _ = protect_remote(process.raw(), remote_base + sec.va as usize, size, protect);
        }
    }
    let _ = protect_remote(process.raw(), remote_base, image.size_of_headers, PAGE_READONLY);

    if image.entry_point != 0 {
        let entry_va = remote_base + image.entry_point as usize;
        let mut stub: Vec<u8> = Vec::new();
        stub.extend_from_slice(&[0x48, 0xB9]);
        stub.extend_from_slice(&(remote_base as u64).to_le_bytes());
        stub.extend_from_slice(&[0xBA, 0x01, 0x00, 0x00, 0x00]);
        stub.extend_from_slice(&[0x4D, 0x31, 0xC0]);
        stub.extend_from_slice(&[0x48, 0xB8]);
        stub.extend_from_slice(&(entry_va as u64).to_le_bytes());
        stub.extend_from_slice(&[0xFF, 0xD0, 0xC3]);
        let stub_mem = RemoteMemory::alloc(process.raw(), stub.len())?;
        write_remote(process.raw(), stub_mem.ptr() as usize, &stub)?;
        protect_remote(process.raw(), stub_mem.ptr() as usize, stub.len(), PAGE_EXECUTE_READ)?;
        let thread = OwnedHandle::new(unsafe {
            CreateRemoteThread(
                process.raw(),
                std::ptr::null(),
                0,
                unsafe { transmute(stub_mem.ptr() as usize) },
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            )
        })
        .ok_or_else(|| format!("CreateRemoteThread failed: {}", last_error()))?;
        let wait = unsafe { WaitForSingleObject(thread.raw(), 10_000) };
        if wait == WAIT_TIMEOUT {
            std::mem::forget(stub_mem);
            return Err("Timed out waiting for DLL entry point.".to_string());
        }
        drop(thread);
    }

    Ok(InjectionReport {
        pid,
        dll: dll.path,
        module_base: remote_base as u64,
        warnings,
    })
}
