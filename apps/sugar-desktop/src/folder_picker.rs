use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr::null_mut};

use windows_sys::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_NONEWFOLDERBUTTON, BIF_RETURNONLYFSDIRS, BROWSEINFOW,
        SHBrowseForFolderW, SHGetPathFromIDListEx,
    },
};

pub fn choose_directory(owner: isize, ldplayer: bool) -> Result<Option<PathBuf>, String> {
    // The folder browser runs on an isolated blocking STA thread.
    if unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) } < 0 {
        return Err("无法打开目录选择器，可直接粘贴安装目录。".into());
    }
    let mut name = [0u16; 260];
    let options = BROWSEINFOW {
        hwndOwner: owner as _,
        pszDisplayName: name.as_mut_ptr(),
        lpszTitle: if ldplayer {
            windows_sys::core::w!("选择雷电安装目录")
        } else {
            windows_sys::core::w!("选择 MuMu 安装目录")
        },
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_NONEWFOLDERBUTTON,
        ..Default::default()
    };
    let selected = unsafe { SHBrowseForFolderW(&options) };
    let result = if selected.is_null() {
        Ok(None)
    } else {
        let mut path = vec![0u16; 32_768];
        let ok =
            unsafe { SHGetPathFromIDListEx(selected, path.as_mut_ptr(), path.len() as u32, 0) };
        unsafe { CoTaskMemFree(selected.cast()) };
        let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
        if ok != 0 && end > 0 {
            Ok(Some(PathBuf::from(OsString::from_wide(&path[..end]))))
        } else {
            Err("无法读取所选目录，可直接粘贴安装目录。".into())
        }
    };
    unsafe { CoUninitialize() };
    result
}
