//! Keeps the display awake while video plays (port of `PowerComponentWin`).
//! `SetThreadExecutionState` is per-thread, so this must be called from a
//! thread that outlives playback; the mpv event thread is used for that.

use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, SetThreadExecutionState, SYSTEM_POWER_STATUS, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};

pub fn set_display_required(required: bool) {
    unsafe {
        if required {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        } else {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// Whether this computer has a battery, i.e. is most likely a laptop or tablet.
pub fn has_battery() -> bool {
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetSystemPowerStatus(&mut status) } != 0;
    ok && status.BatteryFlag != UNKNOWN && status.BatteryFlag & NO_BATTERY == 0
}
