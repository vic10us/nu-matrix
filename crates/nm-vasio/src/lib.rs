//! Virtual ASIO driver (COM in-process server) speaking the shared-memory protocol of
//! VB-Audio Matrix. One DLL serves all eight devices under nu-matrix's own CLSIDs and
//! ASIO names, so it never replaces an installed VB-Audio driver; the shared-memory names are
//! VB-Audio Matrix's, so it works with either engine. `NM_VASIO_MAPPING` overrides the mapping name
//! (tests).

#![cfg(windows)]
#![allow(clippy::missing_safety_doc)]

mod driver;
mod register;

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use nm_asio::{Guid, IClassFactoryVtbl, IID_ICLASSFACTORY, IID_IUNKNOWN, This};
use nm_ipc::{VARIANTS, Variant};

const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const S_FALSE: i32 = 1;

/// nu-matrix driver CLSIDs, in `nm_ipc::VARIANTS` order.
pub const CLSIDS: [&str; 8] = [
    "C9355BD3-4122-463B-A0E8-4F424CE53019", // VASIO8
    "BE83E7D5-F261-449A-AD84-C131779A63AB", // VASIO64A
    "E33D8C51-C0C5-44A3-A2B9-BA6B930DBFF3", // VASIO64B
    "C568B160-6947-453A-A20D-553BB8583D71", // VASIO128
    "F4DDC738-32A8-4789-B767-2E579006897E", // VASIO32
    "F91F2521-559E-4199-BE1E-78A7AE317553", // VASIO256A
    "BF0883D2-C176-4BC2-B9AC-8032E5A0D446", // VASIO256B
    "BDDBA705-A5DC-42CE-B376-AB72B55241FF", // VASIO512
];

/// ASIO name of the nu-matrix driver for a variant (`nu-matrix VASIO-8`, …).
pub fn asio_name(v: &Variant) -> String {
    v.asio_name.replacen("VB-Matrix", "nu-matrix", 1)
}

static OBJECTS: AtomicI32 = AtomicI32::new(0);
static LOCKS: AtomicI32 = AtomicI32::new(0);

#[repr(C)]
struct Factory {
    vtbl: *const IClassFactoryVtbl,
    refs: AtomicU32,
    variant: usize,
}

static FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    query_interface: factory_qi,
    add_ref: factory_add_ref,
    release: factory_release,
    create_instance: factory_create,
    lock_server: factory_lock,
};

unsafe extern "system" fn factory_qi(this: This, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *riid };
    if iid == IID_IUNKNOWN || iid == IID_ICLASSFACTORY {
        unsafe {
            factory_add_ref(this);
            *out = this;
        }
        0
    } else {
        unsafe { *out = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn factory_add_ref(this: This) -> u32 {
    unsafe { (*(this as *const Factory)).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "system" fn factory_release(this: This) -> u32 {
    let n = unsafe { (*(this as *const Factory)).refs.fetch_sub(1, Ordering::AcqRel) - 1 };
    if n == 0 {
        drop(unsafe { Box::from_raw(this as *mut Factory) });
        OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    n
}

unsafe extern "system" fn factory_create(this: This, outer: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = std::ptr::null_mut() };
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let variant = unsafe { (*(this as *const Factory)).variant };
    let obj = driver::Driver::new(&VARIANTS[variant], clsid(variant));
    if obj.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = unsafe { driver::query_interface(obj, riid, out) };
    unsafe { driver::release(obj) };
    hr
}

unsafe extern "system" fn factory_lock(_this: This, lock: i32) -> i32 {
    if lock != 0 {
        LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
    0
}

fn clsid(variant: usize) -> Guid {
    Guid::parse(CLSIDS[variant]).expect("valid CLSID literal")
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(rclsid: *const Guid, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = std::ptr::null_mut() };
    let iid = unsafe { *riid };
    if iid != IID_IUNKNOWN && iid != IID_ICLASSFACTORY {
        return E_NOINTERFACE;
    }
    let want = unsafe { *rclsid };
    let Some(variant) = (0..VARIANTS.len()).find(|&v| clsid(v) == want) else { return CLASS_E_CLASSNOTAVAILABLE };
    let f = Box::new(Factory { vtbl: &FACTORY_VTBL, refs: AtomicU32::new(1), variant });
    OBJECTS.fetch_add(1, Ordering::AcqRel);
    unsafe { *out = Box::into_raw(f) as *mut c_void };
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    if OBJECTS.load(Ordering::Acquire) == 0 && LOCKS.load(Ordering::Acquire) <= 0 { 0 } else { S_FALSE }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> i32 {
    register::register(true)
}

#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> i32 {
    register::register(false)
}

pub(crate) fn object_created() {
    OBJECTS.fetch_add(1, Ordering::AcqRel);
}
pub(crate) fn object_destroyed() {
    OBJECTS.fetch_sub(1, Ordering::AcqRel);
}
