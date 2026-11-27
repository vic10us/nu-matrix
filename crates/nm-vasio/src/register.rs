//! `DllRegisterServer` / `DllUnregisterServer`: `HKCR\CLSID\{clsid}` (InprocServer32, Apartment)
//! and `HKLM\SOFTWARE\ASIO\<name>` (CLSID, Description), like VB-Audio Matrix's self-registration,
//! under nu-matrix's own CLSIDs and names.

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, REG_SZ, RegDeleteTreeW, RegSetKeyValueW};

const SELFREG_E_CLASS: i32 = 0x8004_0201u32 as i32;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn module_path() -> Option<String> {
    let mut m: HMODULE = std::ptr::null_mut();
    let mut buf = [0u16; 1024];
    unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            module_path as *const () as *const u16,
            &mut m,
        ) == 0
        {
            return None;
        }
        let n = GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) as usize;
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
    }
}

fn set(root: HKEY, key: &str, name: Option<&str>, value: &str) -> bool {
    let (k, v) = (wide(key), wide(value));
    let n = name.map(wide);
    let r = unsafe {
        RegSetKeyValueW(root, k.as_ptr(), n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32)
    };
    r == 0
}

pub fn register(install: bool) -> i32 {
    let Some(path) = module_path() else { return SELFREG_E_CLASS };
    let mut ok = true;
    for (k, v) in nm_ipc::VARIANTS.iter().enumerate() {
        let clsid = format!("{{{}}}", crate::CLSIDS[k]);
        let name = crate::asio_name(v);
        let ckey = format!("CLSID\\{clsid}");
        let akey = format!("SOFTWARE\\ASIO\\{name}");
        if install {
            ok &= set(HKEY_CLASSES_ROOT, &ckey, None, &name);
            ok &= set(HKEY_CLASSES_ROOT, &format!("{ckey}\\InprocServer32"), None, &path);
            ok &= set(HKEY_CLASSES_ROOT, &format!("{ckey}\\InprocServer32"), Some("ThreadingModel"), "Apartment");
            ok &= set(HKEY_LOCAL_MACHINE, &akey, Some("CLSID"), &clsid);
            ok &= set(HKEY_LOCAL_MACHINE, &akey, Some("Description"), &name);
        } else {
            unsafe {
                RegDeleteTreeW(HKEY_CLASSES_ROOT, wide(&ckey).as_ptr());
                RegDeleteTreeW(HKEY_LOCAL_MACHINE, wide(&akey).as_ptr());
            }
        }
    }
    if ok { 0 } else { SELFREG_E_CLASS }
}
