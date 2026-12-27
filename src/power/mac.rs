//! Read the lid, display and internal battery through macOS. Never write the
//! panel's brightness or override the user's automatic brightness settings.
use super::Battery;
use std::{
    ffi::{CStr, c_int, c_void},
    ptr,
};

type Object = *const c_void;
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const libc::c_char) -> Object;
    fn IOServiceGetMatchingService(port: u32, matcher: Object) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: Object,
        allocator: Object,
        options: u32,
    ) -> Object;
    fn IOObjectRelease(object: u32) -> c_int;
    fn IOPSCopyPowerSourcesInfo() -> Object;
    fn IOPSCopyPowerSourcesList(info: Object) -> Object;
    fn IOPSGetPowerSourceDescription(info: Object, source: Object) -> Object;
    fn IOPSGetProvidingPowerSourceType(info: Object) -> Object;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        allocator: Object,
        chars: *const libc::c_char,
        encoding: u32,
    ) -> Object;
    fn CFBooleanGetValue(value: Object) -> u8;
    fn CFBooleanGetTypeID() -> usize;
    fn CFGetTypeID(value: Object) -> usize;
    fn CFArrayGetCount(array: Object) -> isize;
    fn CFArrayGetValueAtIndex(array: Object, index: isize) -> Object;
    fn CFDictionaryGetValue(dict: Object, key: Object) -> Object;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(value: Object, ty: isize, result: *mut i32) -> u8;
    fn CFEqual(left: Object, right: Object) -> u8;
    fn CFRelease(value: Object);
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetOnlineDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> c_int;
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
}

// Only for owned Create/Copy results. Get results borrow their container.
struct Owned(Object);
impl Owned {
    fn new(p: Object) -> Option<Self> {
        if p.is_null() { None } else { Some(Self(p)) }
    }
    fn string(name: &CStr) -> Option<Self> {
        // SAFETY: name is NUL-terminated, encoding is kCFStringEncodingUTF8.
        Self::new(unsafe { CFStringCreateWithCString(ptr::null(), name.as_ptr(), 0x08000100) })
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: our non-null Create/Copy result is released exactly once.
        unsafe { CFRelease(self.0) }
    }
}

pub fn property(name: &CStr) -> Option<bool> {
    let key = Owned::string(name)?;
    // SAFETY: the matching dictionary is consumed by GetMatchingService.
    // Release the service even if the property is absent.
    unsafe {
        let matcher = IOServiceMatching(c"IOPMrootDomain".as_ptr());
        if matcher.is_null() {
            return None;
        }
        let service = IOServiceGetMatchingService(0, matcher);
        if service == 0 {
            return None;
        }
        let value = Owned::new(IORegistryEntryCreateCFProperty(
            service,
            key.0,
            ptr::null(),
            0,
        ));
        IOObjectRelease(service);
        let value = value?;
        (CFGetTypeID(value.0) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(value.0) != 0)
    }
}

pub fn battery() -> Option<Battery> {
    // SAFETY: the snapshot and source list outlive all borrowed objects.
    // Check for missing keys and verify the number type before conversion.
    unsafe {
        let info = Owned::new(IOPSCopyPowerSourcesInfo())?;
        let list = Owned::new(IOPSCopyPowerSourcesList(info.0))?;
        let source = IOPSGetProvidingPowerSourceType(info.0);
        if source.is_null() {
            return None;
        }
        let on_battery = CFEqual(source, Owned::string(c"Battery Power")?.0) != 0;
        if !on_battery && CFEqual(source, Owned::string(c"AC Power")?.0) == 0 {
            return None;
        }
        for i in 0..CFArrayGetCount(list.0) {
            let desc = IOPSGetPowerSourceDescription(info.0, CFArrayGetValueAtIndex(list.0, i));
            if desc.is_null() {
                continue;
            }
            let field = |key: &CStr| {
                let value = CFDictionaryGetValue(desc, Owned::string(key)?.0);
                (!value.is_null()).then_some(value)
            };
            if !field(c"Type").is_some_and(|kind| {
                Owned::string(c"InternalBattery").is_some_and(|s| CFEqual(kind, s.0) != 0)
            }) {
                continue;
            }
            // Ignore a source handoff until the battery and system agree.
            if CFEqual(field(c"Power Source State")?, source) == 0 {
                return None;
            }
            let number = |name: &CStr| {
                let value = field(name)?;
                let mut n = 0;
                const SINT32: isize = 3; // kCFNumberSInt32Type
                (CFGetTypeID(value) == CFNumberGetTypeID()
                    && CFNumberGetValue(value, SINT32, &mut n) != 0)
                    .then_some(n)
            };
            return Battery::from_capacity(
                on_battery,
                number(c"Current Capacity")?,
                number(c"Max Capacity")?,
            );
        }
    }
    None
}

/// A display sleep request affects all monitors. Leave docked Macs, displays
/// in transition and desktops entirely to macOS.
pub fn panel_asleep() -> Option<bool> {
    let mut ids = [0u32; 32];
    let mut count = 0;
    // SAFETY: only query the display ID on a successful single-display read.
    unsafe {
        if CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) != 0
            || count != 1
            || CGDisplayIsBuiltin(ids[0]) == 0
        {
            return None;
        }
        Some(CGDisplayIsAsleep(ids[0]) != 0)
    }
}
