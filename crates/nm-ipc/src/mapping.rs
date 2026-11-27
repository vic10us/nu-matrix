use std::ffi::CString;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingA, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingA, PAGE_READWRITE, UnmapViewOfFile,
};

use crate::{Block, Variant};

#[derive(Debug, thiserror::Error)]
pub enum MappingError {
    #[error("shared memory {0} does not exist")]
    NotFound(String),
    #[error("CreateFileMapping failed: {0}")]
    Create(std::io::Error),
    #[error("MapViewOfFile failed: {0}")]
    Map(std::io::Error),
}

/// A mapped `VBVASIOClientV2{…}` block.
pub struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    block: Block,
    created: bool,
}

// SAFETY: the handle and view are process-wide resources; `Block` is Send + Sync.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Opens the block for `variant`; creates and zero-initializes it when `create` is set and
    /// it does not exist yet (the same policy the VB-Audio driver and engine use).
    pub fn open(variant: &'static Variant, create: bool) -> Result<Self, MappingError> {
        Self::open_named(variant, &variant.mapping_name(), create)
    }

    /// Like [`Mapping::open`] with an explicit object name (tests use private names so they never
    /// touch a running engine's blocks).
    pub fn open_named(variant: &'static Variant, name: &str, create: bool) -> Result<Self, MappingError> {
        let display = name.to_string();
        let name = CString::new(name).expect("no NUL in name");
        let size = variant.mapping_size();
        // SAFETY: plain Win32 calls with valid arguments; handles are checked before use.
        unsafe {
            let mut created = false;
            let mut handle = OpenFileMappingA(FILE_MAP_ALL_ACCESS, 0, name.as_ptr() as _);
            if handle.is_null() {
                if !create {
                    return Err(MappingError::NotFound(display));
                }
                handle = CreateFileMappingA(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    size as u32,
                    name.as_ptr() as _,
                );
                if handle.is_null() {
                    return Err(MappingError::Create(std::io::Error::last_os_error()));
                }
                created = true;
            }
            let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size);
            if view.Value.is_null() {
                let err = std::io::Error::last_os_error();
                CloseHandle(handle);
                return Err(MappingError::Map(err));
            }
            // Pagefile-backed sections are zero-filled by the OS; VB-Audio Matrix zeroes explicitly.
            if created {
                std::ptr::write_bytes(view.Value as *mut u8, 0, size);
            }
            let block = Block::from_raw(view.Value as *mut u8, size, variant);
            Ok(Self { handle, view, block, created })
        }
    }

    /// True if this process created the block (and must initialize its header).
    pub fn created(&self) -> bool {
        self.created
    }

    pub fn block(&self) -> &Block {
        &self.block
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the view and handle were obtained in `open` and are released exactly once.
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.handle);
        }
    }
}
