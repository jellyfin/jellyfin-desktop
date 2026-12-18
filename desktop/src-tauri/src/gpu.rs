//! The graphics chip that renders the video, read once from DXGI. Adapter 0 is
//! the one Windows gives this app, which is also the one mpv's D3D11 output uses.

use std::ffi::c_void;
use std::sync::OnceLock;
use windows_sys::core::GUID;

// The bindings in use don't cover DXGI; these two are fixed parts of its ABI.
#[repr(C)]
#[allow(non_snake_case)]
struct DXGI_ADAPTER_DESC1 {
    Description: [u16; 128],
    VendorId: u32,
    DeviceId: u32,
    SubSysId: u32,
    Revision: u32,
    DedicatedVideoMemory: usize,
    DedicatedSystemMemory: usize,
    SharedSystemMemory: usize,
    AdapterLuid: [u32; 2],
    Flags: u32,
}
const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

#[link(name = "dxgi")]
extern "system" {
    fn CreateDXGIFactory1(riid: *const GUID, factory: *mut *mut c_void) -> i32;
}

#[derive(Debug, Clone)]
pub struct Adapter {
    pub name: String,
    pub dedicated_mb: u64,
    pub software: bool,
}

const IID_IDXGI_FACTORY1: GUID = GUID::from_u128(0x770aae78_f26f_4dba_a829_253c83d1b387);
// Places in the COM tables (IUnknown 0-2, IDXGIObject 3-6, ...).
const RELEASE: usize = 2;
const FACTORY1_ENUM_ADAPTERS1: usize = 12;
const ADAPTER1_GET_DESC1: usize = 10;

/// The adapter, or `None` if DXGI can't say (then nothing is assumed about it).
pub fn primary() -> Option<&'static Adapter> {
    static ADAPTER: OnceLock<Option<Adapter>> = OnceLock::new();
    ADAPTER.get_or_init(|| unsafe { read() }).as_ref()
}

unsafe fn method<T: Copy>(object: *mut c_void, index: usize) -> T {
    let table = *(object as *const *const usize);
    std::mem::transmute_copy(&*table.add(index))
}

unsafe fn read() -> Option<Adapter> {
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumAdapters1 = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDesc1 = unsafe extern "system" fn(*mut c_void, *mut DXGI_ADAPTER_DESC1) -> i32;

    let mut factory: *mut c_void = std::ptr::null_mut();
    if CreateDXGIFactory1(&IID_IDXGI_FACTORY1, &mut factory) < 0 || factory.is_null() {
        return None;
    }
    let mut adapter: *mut c_void = std::ptr::null_mut();
    let found = method::<EnumAdapters1>(factory, FACTORY1_ENUM_ADAPTERS1)(factory, 0, &mut adapter);
    method::<Release>(factory, RELEASE)(factory);
    if found < 0 || adapter.is_null() {
        return None;
    }
    let mut desc: DXGI_ADAPTER_DESC1 = std::mem::zeroed();
    let ok = method::<GetDesc1>(adapter, ADAPTER1_GET_DESC1)(adapter, &mut desc);
    method::<Release>(adapter, RELEASE)(adapter);
    if ok < 0 {
        return None;
    }
    let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
    Some(Adapter {
        name: String::from_utf16_lossy(&desc.Description[..len]),
        dedicated_mb: desc.DedicatedVideoMemory as u64 / (1024 * 1024),
        software: desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE != 0,
    })
}
