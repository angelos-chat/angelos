//! A `tracing` writer for Android's logcat, which is where Android keeps a process's log (it
//! discards stdout). Each event becomes one logcat entry under the tag `hermes_core`, with its
//! level as the entry's priority (so the text leaves the level out).

use std::ffi::CString;
use std::io;
use std::os::raw::{c_char, c_int};

use tracing::{Level, Metadata};
use tracing_subscriber::fmt::MakeWriter;

#[link(name = "log")]
extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

const TAG: &[u8] = b"hermes_core\0";

// `android_LogPriority` (`android/log.h`).
const VERBOSE: c_int = 2;
const DEBUG: c_int = 3;
const INFO: c_int = 4;
const WARN: c_int = 5;
const ERROR: c_int = 6;

pub(crate) struct Logcat;

/// One formatted event, written to logcat when the formatter drops it.
pub(crate) struct Entry {
    priority: c_int,
    text: Vec<u8>,
}

impl<'a> MakeWriter<'a> for Logcat {
    type Writer = Entry;

    fn make_writer(&'a self) -> Entry {
        Entry { priority: INFO, text: Vec::new() }
    }

    fn make_writer_for(&'a self, meta: &Metadata<'_>) -> Entry {
        let priority = match *meta.level() {
            Level::TRACE => VERBOSE,
            Level::DEBUG => DEBUG,
            Level::INFO => INFO,
            Level::WARN => WARN,
            Level::ERROR => ERROR,
        };
        Entry { priority, text: Vec::new() }
    }
}

impl io::Write for Entry {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut text = std::mem::take(&mut self.text);
        while text.last() == Some(&b'\n') {
            text.pop();
        }
        if text.is_empty() {
            return;
        }
        // A C string cannot hold NUL; the formatter never writes one, but a field value might.
        text.iter_mut().filter(|b| **b == 0).for_each(|b| *b = b' ');
        let Ok(text) = CString::new(text) else { return };
        // SAFETY: both pointers are NUL-terminated strings that outlive the call.
        unsafe {
            __android_log_write(self.priority, TAG.as_ptr().cast(), text.as_ptr());
        }
    }
}
