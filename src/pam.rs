// SPDX-License-Identifier: GPL-3.0-or-later
//! Checks the user's password with PAM, the same way the login screen does.
//!
//! Only `pam_authenticate` is used: no session is opened and no credentials change. As an
//! ordinary user, pam_unix checks the password through its setuid helper (unix_chkpwd),
//! which only answers for the user running it. Calls block (a wrong password takes about
//! two seconds), so run [`authenticate`] off the main thread.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;

const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_CONV_ERR: c_int = 19;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
/// pam_authenticate flag: fail if the password is empty instead of accepting it.
const PAM_DISALLOW_NULL_AUTHTOK: c_int = 0x0001;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type ConvFn = extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int;

#[repr(C)]
struct PamConv {
    conv: ConvFn,
    appdata_ptr: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(service: *const c_char, user: *const c_char, conv: *const PamConv, pamh: *mut *mut c_void) -> c_int;
    fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut c_void, status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut c_void, errnum: c_int) -> *const c_char;
}

/// The PAM service: Suave's own file if installed (/etc/pam.d/suave), else "login".
fn service() -> &'static CStr {
    if std::path::Path::new("/etc/pam.d/suave").exists() { c"suave" } else { c"login" }
}

struct Conversation {
    password: CString,
    /// Whether the password was handed over already: answer one prompt only.
    answered: bool,
    /// Error and info messages from PAM modules (e.g. "account locked").
    messages: Vec<String>,
}

extern "C" fn converse(
    count: c_int,
    messages: *mut *const PamMessage,
    responses: *mut *mut PamResponse,
    data: *mut c_void,
) -> c_int {
    if count <= 0 || messages.is_null() || responses.is_null() || data.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: PAM passes back the pointer given to pam_start, which outlives the call.
    let conv = unsafe { &mut *(data as *mut Conversation) };
    let count = count as usize;
    // PAM frees the replies with free(), so they must come from malloc.
    // SAFETY: calloc of `count` zeroed responses; checked for null below.
    let replies = unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if replies.is_null() {
        return PAM_BUF_ERR;
    }
    for i in 0..count {
        // SAFETY: Linux-PAM passes an array of `count` message pointers.
        let msg = unsafe { &**messages.add(i) };
        let text = if msg.msg.is_null() {
            String::new()
        } else {
            // SAFETY: PAM message texts are NUL-terminated strings.
            unsafe { CStr::from_ptr(msg.msg) }.to_string_lossy().trim().to_string()
        };
        match msg.msg_style {
            PAM_PROMPT_ECHO_OFF if !conv.answered => {
                conv.answered = true;
                // SAFETY: strdup copies the NUL-terminated password into malloc'd memory.
                let copy = unsafe { libc::strdup(conv.password.as_ptr()) };
                if copy.is_null() {
                    free_replies(replies, i);
                    return PAM_BUF_ERR;
                }
                // SAFETY: `i < count`, inside the calloc'd array.
                unsafe { (*replies.add(i)).resp = copy };
            }
            PAM_ERROR_MSG | PAM_TEXT_INFO => {
                if !text.is_empty() {
                    conv.messages.push(text);
                }
            }
            // A second password prompt (e.g. a one-time code) or a visible prompt: not supported.
            _ => {
                free_replies(replies, i);
                return PAM_CONV_ERR;
            }
        }
    }
    // SAFETY: PAM takes ownership of the array.
    unsafe { *responses = replies };
    PAM_SUCCESS
}

/// Frees the first `filled` replies (wiping passwords first) and the array.
fn free_replies(replies: *mut PamResponse, filled: usize) {
    for i in 0..filled {
        // SAFETY: entries below `filled` were set by us (or left null by calloc).
        let resp = unsafe { (*replies.add(i)).resp };
        if !resp.is_null() {
            // SAFETY: resp is a NUL-terminated malloc'd string from strdup.
            unsafe {
                let len = libc::strlen(resp);
                wipe(resp as *mut u8, len);
                libc::free(resp as *mut c_void);
            }
        }
    }
    // SAFETY: allocated with calloc above.
    unsafe { libc::free(replies as *mut c_void) };
}

/// Overwrites memory in a way the compiler won't optimize away.
unsafe fn wipe(ptr: *mut u8, len: usize) {
    for i in 0..len {
        // SAFETY: the caller guarantees `len` writable bytes at `ptr`.
        unsafe { ptr::write_volatile(ptr.add(i), 0) };
    }
}

/// Wipes a password held in a String.
pub fn wipe_string(s: &mut String) {
    // SAFETY: zero bytes are valid UTF-8.
    unsafe { wipe(s.as_mut_ptr(), s.len()) };
    s.clear();
}

/// Checks `password` for `user`. `Err` holds a message to show, e.g. "Wrong password".
pub fn authenticate(user: &str, mut password: String) -> Result<(), String> {
    let user = CString::new(user).map_err(|_| "Invalid user name".to_string())?;
    let bytes = std::mem::take(&mut password).into_bytes();
    let pw = match CString::new(bytes) {
        Ok(c) => c,
        Err(e) => {
            let mut b = e.into_vec();
            // SAFETY: wiping our own buffer.
            unsafe { wipe(b.as_mut_ptr(), b.len()) };
            return Err("Wrong password".into());
        }
    };
    let mut conv = Box::new(Conversation { password: pw, answered: false, messages: Vec::new() });
    let pam_conv = PamConv { conv: converse, appdata_ptr: &mut *conv as *mut Conversation as *mut c_void };
    let mut handle: *mut c_void = ptr::null_mut();
    // SAFETY: valid NUL-terminated strings and a conversation that outlives the handle.
    let rc = unsafe { pam_start(service().as_ptr(), user.as_ptr(), &pam_conv, &mut handle) };
    let result = if rc != PAM_SUCCESS || handle.is_null() {
        Err("Couldn't check the password (PAM isn't working)".to_string())
    } else {
        // SAFETY: `handle` came from a successful pam_start.
        let rc = unsafe { pam_authenticate(handle, PAM_DISALLOW_NULL_AUTHTOK) };
        let outcome = if rc == PAM_SUCCESS {
            Ok(())
        } else if let Some(msg) = conv.messages.last() {
            // e.g. pam_faillock: "The account is locked due to 3 failed logins."
            Err(msg.clone())
        } else if rc == 7 {
            // PAM_AUTH_ERR
            Err("Wrong password".to_string())
        } else {
            // SAFETY: pam_strerror returns a static string.
            let text = unsafe { pam_strerror(handle, rc) };
            Err(if text.is_null() { "Wrong password".to_string() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() })
        };
        // SAFETY: ends the transaction started above; the handle isn't used afterwards.
        unsafe { pam_end(handle, rc) };
        outcome
    };
    let mut bytes = conv.password.into_bytes();
    // SAFETY: wiping our own buffer.
    unsafe { wipe(bytes.as_mut_ptr(), bytes.len()) };
    result
}
