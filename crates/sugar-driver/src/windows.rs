use std::{
    ffi::{OsStr, OsString},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    },
    Security::{
        Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW},
        WinTrust::{
            WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
            WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_STATEACTION_CLOSE,
            WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
            WTHelperProvDataFromStateData, WinVerifyTrust,
        },
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Registry::{HKEY, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
        Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn process_images(names: &[&str]) -> Vec<PathBuf> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let snapshot = Handle(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    let mut ok = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while ok != 0 {
        let end = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = OsString::from_wide(&entry.szExeFile[..end]);
        if names
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
            && let Some(image) = process_image(entry.th32ProcessID)
        {
            found.push(image);
        }
        ok = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    found
}

pub(crate) fn process_image(pid: u32) -> Option<PathBuf> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let handle = Handle(handle);
    let mut path = vec![0; 32_768];
    let mut size = path.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, path.as_mut_ptr(), &mut size) };
    (ok != 0).then(|| PathBuf::from(OsString::from_wide(&path[..size as usize])))
}

pub(crate) fn watch_process(pid: u32) -> Option<OwnedHandle> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(crate) fn process_alive(handle: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

pub(crate) fn ipv4_tcp_table() -> Option<Vec<MIB_TCPROW_OWNER_PID>> {
    const AF_INET: u32 = 2;
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;

    let mut size = 0;
    let mut buffer = Vec::<u32>::new();
    for _ in 0..3 {
        let pointer = if buffer.is_empty() {
            null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        match unsafe {
            GetExtendedTcpTable(pointer, &mut size, 0, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0)
        } {
            ERROR_INSUFFICIENT_BUFFER => buffer.resize((size as usize).div_ceil(4), 0),
            ERROR_SUCCESS => {
                let count = *buffer.first()? as usize;
                // The IPv4 owner table is a DWORD count followed by DWORD-aligned rows.
                if count > (buffer.len() - 1) * 4 / size_of::<MIB_TCPROW_OWNER_PID>() {
                    return None;
                }
                let rows = unsafe {
                    std::slice::from_raw_parts(
                        buffer.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(),
                        count,
                    )
                };
                return Some(rows.to_vec());
            }
            _ => return None,
        }
    }
    None
}

/// Only an offline-verified vendor manager may be launched from a process-derived directory.
pub(crate) fn signed_by(tool: &Path, signer_name: &str) -> bool {
    let wide: Vec<_> = tool.as_os_str().encode_wide().chain([0]).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let verified = WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        ) == 0;
        let mut vendor = false;
        if verified {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !provider.is_null()
                && let Some(signer) = WTHelperGetProvSignerFromChain(provider, 0, 0, 0).as_ref()
                && signer.csCertChain > 0
                && let Some(subject) = signer.pasCertChain.as_ref()
                && !subject.pCert.is_null()
            {
                let mut name = [0u16; 256];
                let length = CertGetNameStringW(
                    subject.pCert,
                    CERT_NAME_SIMPLE_DISPLAY_TYPE,
                    0,
                    null(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                );
                vendor = length > 1
                    && OsString::from_wide(&name[..length as usize - 1])
                        .eq_ignore_ascii_case(OsStr::new(signer_name));
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        vendor
    }
}

pub(crate) fn registry_location(hive: HKEY, view: u32, key: &str, value: &str) -> Option<PathBuf> {
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let flags = view | RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // RegGetValueW expands REG_EXPAND_SZ and reports the size in bytes including NUL.
    let mut size = 0;
    let status = unsafe {
        RegGetValueW(
            hive,
            key.as_ptr(),
            value.as_ptr(),
            flags,
            null_mut(),
            null_mut(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS || size == 0 || size > 65_536 {
        return None;
    }
    let mut path = vec![0u16; (size as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            hive,
            key.as_ptr(),
            value.as_ptr(),
            flags,
            null_mut(),
            path.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    path_from_registry(&path[..size as usize / 2])
}

pub(crate) fn path_from_registry(buffer: &[u16]) -> Option<PathBuf> {
    let end = buffer.iter().rposition(|&unit| unit != 0)? + 1;
    let path = &buffer[..end];
    if path.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(path)))
}
