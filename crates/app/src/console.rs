//! Windows only: the log of a release build, which has no console of its own.
//!
//! A release `cairn.exe` is a windowed program, so that starting it opens no console window. The
//! shell that starts it doesn't wait for it either. If Cairn joined that shell's console every
//! time, Ctrl+C at the next prompt or closing the terminal would end Cairn, with whatever Local
//! write Job was running. So it joins only when `RUST_LOG` asks for a log.

use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

/// Call before anything is written. Output that was redirected still goes where it was sent.
pub fn join_if_logging() {
    if std::env::var_os("RUST_LOG").is_some_and(|filter| !filter.is_empty()) {
        // SAFETY: takes no pointers. It fails if there is no console to join, or if this is a
        // debug build, which has one already. Either way there is nothing left to do.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}
