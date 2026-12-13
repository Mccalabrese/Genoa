//! The narrow, owned wrapper around libxkbcommon used by the Wayland keyboard.
//!
//! `xkbcommon-dl` provides pre-generated dynamic bindings, avoiding a bindgen
//! and libclang build dependency in the installed locker. This module owns all
//! foreign pointers, validates Wayland's supplied keymap size before reading,
//! and exposes only Rust values to the rest of the program.

#![allow(unsafe_code)]

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::fd::OwnedFd,
    ptr::NonNull,
};

use xkbcommon_dl::{
    XkbCommon, keysyms, xkb_context, xkb_context_flags, xkb_keymap, xkb_keymap_compile_flags,
    xkb_keymap_format, xkb_state,
};
use zeroize::Zeroizing;

const UTF8_BUFFER_LEN: usize = 256;

pub struct KeyboardInput {
    library: &'static XkbCommon,
    context: NonNull<xkb_context>,
    state: Option<KeyboardState>,
}

struct KeyboardState {
    library: &'static XkbCommon,
    keymap: NonNull<xkb_keymap>,
    state: NonNull<xkb_state>,
    // Keep the source alive for the full keymap lifetime. libxkbcommon parses
    // the buffer today, but retaining it makes that lifetime explicit.
    _source: String,
}

impl KeyboardInput {
    pub fn new() -> Result<Self, String> {
        let library = xkbcommon_dl::xkbcommon_option()
            .ok_or_else(|| "libxkbcommon is unavailable".to_string())?;
        // SAFETY: this passes the documented flags value and does not retain
        // borrowed Rust data. The returned pointer is immediately null-checked
        // and owned by `KeyboardInput` until its matching unref call.
        let context = NonNull::new(unsafe {
            (library.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS)
        })
        .ok_or_else(|| "could not create an XKB context".to_string())?;
        Ok(Self {
            library,
            context,
            state: None,
        })
    }

    pub fn load_keymap(&mut self, fd: OwnedFd, size: usize) -> Result<(), String> {
        let source = read_keymap_source(File::from(fd), size)?;
        // SAFETY: context is live for this call; `source` is valid UTF-8 and
        // retained in `KeyboardState` for at least as long as the keymap; its
        // pointer/length describe exactly that allocation.
        let keymap = NonNull::new(unsafe {
            (self.library.xkb_keymap_new_from_buffer)(
                self.context.as_ptr(),
                source.as_ptr().cast(),
                source.len(),
                xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        })
        .ok_or_else(|| "libxkbcommon rejected the keyboard layout".to_string())?;
        // SAFETY: `keymap` is non-null and owned by this function until it is
        // transferred into `KeyboardState` below.
        let Some(state) = NonNull::new(unsafe { (self.library.xkb_state_new)(keymap.as_ptr()) })
        else {
            // SAFETY: `keymap` has not been transferred to `KeyboardState`,
            // and this is its sole matching unref call on this error path.
            unsafe { (self.library.xkb_keymap_unref)(keymap.as_ptr()) };
            return Err("could not create keyboard state".to_string());
        };

        self.state = Some(KeyboardState {
            library: self.library,
            keymap,
            state,
            _source: source,
        });
        Ok(())
    }

    pub fn reset(&mut self) {
        self.state = None;
    }

    pub fn key_text(&self, wayland_key: u32) -> Option<Zeroizing<String>> {
        let state = self.state.as_ref()?;
        let keycode = wayland_key.checked_add(8)?;
        let mut buffer = Zeroizing::new([0_i8; UTF8_BUFFER_LEN]);
        // SAFETY: state is live, `buffer` is writable for its exact supplied
        // length, and libxkbcommon writes at most that many bytes.
        let written = unsafe {
            (self.library.xkb_state_key_get_utf8)(
                state.state.as_ptr(),
                keycode,
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        let written = usize::try_from(written).ok()?;
        if written == 0 || written >= buffer.len() {
            return None;
        }
        let bytes = buffer[..written]
            .iter()
            .map(|byte| byte.cast_unsigned())
            .collect::<Vec<_>>();
        String::from_utf8(bytes).ok().map(Zeroizing::new)
    }

    pub fn keysym(&self, wayland_key: u32) -> Option<u32> {
        let state = self.state.as_ref()?;
        let keycode = wayland_key.checked_add(8)?;
        // SAFETY: state is live and `keycode` is the protocol key plus XKB's
        // documented offset.
        Some(unsafe { (self.library.xkb_state_key_get_one_sym)(state.state.as_ptr(), keycode) })
    }

    pub fn update_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(state) = self.state.as_ref() {
            // SAFETY: state is live and all masks/layout indexes are received
            // directly from the active Wayland seat.
            let _ = unsafe {
                (self.library.xkb_state_update_mask)(
                    state.state.as_ptr(),
                    depressed,
                    latched,
                    locked,
                    0,
                    0,
                    group,
                )
            };
        }
    }

    pub fn is_backspace_or_delete(&self, wayland_key: u32) -> bool {
        matches!(
            self.keysym(wayland_key),
            Some(keysyms::BackSpace | keysyms::Delete)
        )
    }

    pub fn is_submit(&self, wayland_key: u32) -> bool {
        matches!(
            self.keysym(wayland_key),
            Some(keysyms::Return | keysyms::KP_Enter)
        )
    }

    pub fn is_cancel(&self, wayland_key: u32) -> bool {
        matches!(self.keysym(wayland_key), Some(keysyms::Escape))
    }
}

fn read_keymap_source(mut file: File, size: usize) -> Result<String, String> {
    // A Wayland keymap arrives over SCM_RIGHTS. The received descriptor can
    // share its file-description cursor with the compositor, so it is not
    // safe to assume that a normal `read` begins at byte zero. Starting from
    // the advertised beginning makes later locks independent of that cursor.
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("could not seek the keyboard layout: {error}"))?;

    let mut bytes = vec![0_u8; size];
    file.read_exact(&mut bytes)
        .map_err(|error| format!("could not read the complete keyboard layout: {error}"))?;
    String::from_utf8(bytes)
        .map_err(|_| "the compositor supplied a non-UTF-8 keyboard layout".to_string())
}

impl Drop for KeyboardState {
    fn drop(&mut self) {
        // Both pointers originate from libxkbcommon constructors and are owned
        // exclusively by this value. State must be released before keymap.
        // SAFETY: both pointers are non-null, each is owned exactly once here,
        // and the state is released before its keymap.
        unsafe {
            (self.library.xkb_state_unref)(self.state.as_ptr());
            (self.library.xkb_keymap_unref)(self.keymap.as_ptr());
        }
    }
}

impl Drop for KeyboardInput {
    fn drop(&mut self) {
        // Struct fields are dropped after `Drop::drop` returns. Release the
        // state/keymap first because both are children of this XKB context.
        drop(self.state.take());
        // SAFETY: `context` is non-null and owned exactly once by this value.
        unsafe { (self.library.xkb_context_unref)(self.context.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Seek, SeekFrom, Write};

    use super::read_keymap_source;

    #[test]
    fn keymap_reader_rewinds_the_received_descriptor() -> Result<(), Box<dyn std::error::Error>> {
        let mut file = tempfile::tempfile()?;
        file.write_all(b"xkb_keymap\0")?;
        file.seek(SeekFrom::End(0))?;

        assert_eq!(read_keymap_source(file, 11)?, "xkb_keymap\0");
        Ok(())
    }
}
