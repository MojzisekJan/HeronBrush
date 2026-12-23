//! The language the platform itself is set to, for a process whose environment does not
//! name one: a Windows, macOS, iOS, Android or browser user picks it in the system settings.

/// The user's first language as a BCP 47 tag such as `cs-CZ`, where the platform says.
#[cfg(windows)]
pub(crate) fn read() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, length: i32) -> i32;
    }
    // LOCALE_NAME_MAX_LENGTH, which counts the terminating zero.
    let mut name = [0u16; 85];
    // SAFETY: name is writable for the length given, and the call keeps no pointer to it.
    let written = unsafe { GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
    let length = usize::try_from(written).ok()?.checked_sub(1)?;
    String::from_utf16(name.get(..length)?).ok()
}

#[cfg(target_vendor = "apple")]
pub(crate) fn read() -> Option<String> {
    use std::ffi::{c_char, c_void, CStr};
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(object: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    let mut name = [0 as c_char; 128];
    // SAFETY: the array is owned here until the release below and holds strings. The first
    // one is read only when there is one, into a buffer of the size given.
    let written = unsafe {
        let languages = CFLocaleCopyPreferredLanguages();
        if languages.is_null() {
            return None;
        }
        let written = CFArrayGetCount(languages) > 0
            && CFStringGetCString(
                CFArrayGetValueAtIndex(languages, 0),
                name.as_mut_ptr(),
                name.len() as isize,
                UTF8,
            ) != 0;
        CFRelease(languages);
        written
    };
    if !written {
        return None;
    }
    // SAFETY: a successful call ended the name with a zero inside the buffer.
    let name = unsafe { CStr::from_ptr(name.as_ptr()) };
    name.to_str().ok().map(str::to_owned)
}

#[cfg(target_os = "android")]
pub(crate) fn read() -> Option<String> {
    // The language the user chose, then the one the device came with.
    [c"persist.sys.locale", c"ro.product.locale"]
        .into_iter()
        .find_map(|key| {
            let mut value = [0u8; libc::PROP_VALUE_MAX as usize];
            // SAFETY: key ends with a zero and value has the size the call writes at most.
            let length =
                unsafe { libc::__system_property_get(key.as_ptr(), value.as_mut_ptr().cast()) };
            let value = value.get(..usize::try_from(length).ok()?)?;
            let value = std::str::from_utf8(value).ok()?;
            (!value.is_empty()).then(|| value.to_owned())
        })
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn read() -> Option<String> {
    web_sys::window()?.navigator().language()
}

/// Elsewhere the environment is where the desktop says it.
#[cfg(not(any(
    windows,
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
pub(crate) fn read() -> Option<String> {
    None
}
