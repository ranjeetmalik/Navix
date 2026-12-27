// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The named pipe transport of the external preview program (`external.rs`): one line written to
//! `\\.\pipe\<name>`, then the pipe is closed. The program on the other end reads one line per
//! connection, so it needs no new process for each preview.
//!
//! Connecting never waits for a pipe that isn't there (`ERROR_FILE_NOT_FOUND` comes back at once,
//! reported as [`io::ErrorKind::NotFound`]); a pipe that is busy with another client is waited for
//! at most the time given. The pipe is opened for writing only, with the lowest impersonation
//! level, so the server learns nothing about Arke and can't act as this user.
//!
//! Seer (`preview_handler.rs` in the app) is the one preview program with a request/reply pipe:
//! [`seer_rpc`] speaks its named-pipe JSON-RPC 2.0 transport exactly as its SDK documents it
//! (ccseer/Seer-sdk `IPC_PROMPT.md`): `\\.\pipe\Seer.IPC.v2.<SessionId>`, one single-line UTF-8
//! JSON frame each way, opened with access mask `0x0012018B` (never `GENERIC_WRITE`, which Seer
//! refuses) and `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, in message read mode. The
//! server is verified before anything is written: its session must be this process's session and
//! the pipe's owner this user, the administrators or SYSTEM, or the connection is dropped
//! (fail closed, as the SDK requires). No event subscription is taken out, so one synchronous
//! connection per call is enough and nothing runs in the background.

use std::io::{self, Write as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_PIPE_BUSY;
use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::core::PCWSTR;

/// How long a hand-off waits while the pipe is busy with another message. A server takes one
/// connection at a time and is listening again right after it has read its line.
pub const BUSY_WAIT: Duration = Duration::from_millis(200);

/// Writes `line` to the pipe at `pipe` (`\\.\pipe\...`) and closes it. `NotFound` when the pipe
/// doesn't exist, `TimedOut` when it stayed busy for `busy_wait`. Background thread.
pub fn send_line(pipe: &str, line: &str, busy_wait: Duration) -> io::Result<()> {
    let deadline = Instant::now() + busy_wait;
    let mut file = loop {
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(pipe);
        match opened {
            Ok(file) => break file,
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY.0.cast_signed()) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the pipe stayed busy",
                    ));
                }
                let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1);
                let name = arke_core::wide(pipe);
                // Ignored: the loop tries to open the pipe again either way, until the deadline.
                // SAFETY: name is a NUL-terminated UTF-16 string valid for the call.
                let _ = unsafe { WaitNamedPipeW(PCWSTR(name.as_ptr()), ms) };
            }
            Err(err) => return Err(err),
        }
    };
    // Closing the handle after the write is fine: the server still reads what was written.
    file.write_all(line.as_bytes())
}

/// Whether a pipe at `pipe` exists, without connecting to it (a busy pipe exists too).
/// Background thread.
pub fn pipe_exists(pipe: &str) -> bool {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, GetLastError};
    let name = arke_core::wide(pipe);
    // SAFETY: name is NUL-terminated and outlives the call; waits 1 ms at most.
    if unsafe { WaitNamedPipeW(PCWSTR(name.as_ptr()), 1) }.as_bool() {
        return true;
    }
    // SAFETY: no arguments; reads this thread's last error, set by the call above.
    let error = unsafe { GetLastError() };
    error != ERROR_FILE_NOT_FOUND
}

/// This process's Windows session id, which names Seer's pipe.
fn session_id() -> Option<u32> {
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    let mut session = 0u32;
    // SAFETY: no arguments; returns this process's ID.
    let pid = unsafe { GetCurrentProcessId() };
    // SAFETY: session is a valid out pointer.
    unsafe { ProcessIdToSessionId(pid, &raw mut session) }
        .is_ok()
        .then_some(session)
}

/// Seer's IPC pipe for this session (`\\.\pipe\Seer.IPC.v2.<SessionId>`).
pub fn seer_pipe_name() -> Option<String> {
    session_id().map(|session| format!(r"\\.\pipe\Seer.IPC.v2.{session}"))
}

/// The access Seer's SDK requires on its pipe. `GENERIC_WRITE` includes
/// `FILE_CREATE_PIPE_INSTANCE` and is refused with access denied.
const SEER_ACCESS: u32 = 0x0012_018B;
/// `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`: Seer may identify this
/// process, never impersonate it.
const SEER_QOS: u32 = 0x0010_0000 | 0x0001_0000;
/// Seer's frames are at most 64 KiB each way.
const SEER_FRAME_MAX: usize = 64 * 1024;

/// One Seer JSON-RPC request: connects, verifies the server (see the module
/// notes), writes `request` as one line and reads the one-line reply.
/// `NotFound` when Seer isn't running (or its pipe is turned off in its
/// settings); `PermissionDenied` when the pipe's server isn't this session's
/// Seer owned by this user, the administrators or SYSTEM. Background thread.
pub fn seer_rpc(request: &str, busy_wait: Duration) -> io::Result<String> {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_PIPE_BUSY, HLOCAL};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE, OPEN_EXISTING, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        GetNamedPipeServerSessionId, PIPE_READMODE_MESSAGE, SetNamedPipeHandleState,
    };
    use windows::core::Owned;

    if request.len() > SEER_FRAME_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the Seer request is over its 64 KiB frame limit",
        ));
    }
    let session = session_id()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no Windows session id"))?;
    let pipe = format!(r"\\.\pipe\Seer.IPC.v2.{session}");
    let name = arke_core::wide(&pipe);
    let deadline = Instant::now() + busy_wait;
    let handle = loop {
        // SAFETY: name is a NUL-terminated UTF-16 string valid for the call; no
        // security attributes, no template file.
        let opened = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                SEER_ACCESS,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(SEER_QOS),
                None,
            )
        };
        match opened {
            // SAFETY: CreateFileW returned a new handle that only this function holds.
            Ok(handle) => break unsafe { Owned::new(handle) },
            Err(err) if err.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Seer's pipe stayed busy",
                    ));
                }
                let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1);
                // Ignored: the loop tries again either way, until the deadline.
                // SAFETY: name is a NUL-terminated UTF-16 string valid for the call.
                let _ = unsafe { WaitNamedPipeW(PCWSTR(name.as_ptr()), ms) };
            }
            Err(err) => return Err(io::Error::from_raw_os_error(err.code().0 & 0xFFFF)),
        }
    };
    // Fail closed, as Seer's SDK requires: the server must be in this session
    // and the pipe owned by this user, the administrators or SYSTEM. Anything
    // else could be another program squatting on the name.
    let mut server_session = 0u32;
    // SAFETY: handle is a connected pipe; server_session is a valid out pointer.
    let same_session = unsafe { GetNamedPipeServerSessionId(*handle, &raw mut server_session) }
        .is_ok()
        && server_session == session;
    let owner = (|| {
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: handle is open with READ_CONTROL (part of SEER_ACCESS) for as
        // long as it is borrowed; both out pointers are valid.
        let status = unsafe {
            GetSecurityInfo(
                *handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&raw mut owner),
                None,
                None,
                None,
                Some(&raw mut descriptor),
            )
        };
        if status.is_err() {
            return None;
        }
        // SAFETY: GetSecurityInfo allocated the descriptor for this function;
        // LocalFree'd on drop, after the owner inside it is read below.
        let _memory = unsafe { Owned::new(HLOCAL(descriptor.0)) };
        // SAFETY: on success owner points to a SID inside the descriptor, or is null.
        (!owner.is_invalid())
            .then(|| super::elevation::sid_text(owner))
            .flatten()
    })();
    const SYSTEM: &str = "S-1-5-18";
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    let trusted = owner.is_some_and(|owner| {
        owner == SYSTEM
            || owner == ADMINISTRATORS
            || super::elevation::user_sid().is_some_and(|me| me == owner)
    });
    if !same_session || !trusted {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Seer's pipe is not owned by this user in this session",
        ));
    }
    let mode = PIPE_READMODE_MESSAGE;
    // SAFETY: handle is a valid pipe HANDLE; mode is valid for the call.
    unsafe { SetNamedPipeHandleState(*handle, Some(&raw const mode), None, None) }
        .map_err(|err| io::Error::from_raw_os_error(err.code().0 & 0xFFFF))?;
    let mut line = request.trim_end_matches(['\r', '\n']).to_owned();
    line.push('\n');
    let mut written = 0u32;
    // SAFETY: handle is a connected pipe; line's bytes are valid for the call and
    // written is a valid out pointer; synchronous mode needs no OVERLAPPED.
    unsafe { WriteFile(*handle, Some(line.as_bytes()), Some(&raw mut written), None) }
        .map_err(|err| io::Error::from_raw_os_error(err.code().0 & 0xFFFF))?;
    if written as usize != line.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "Seer's pipe took only part of the request",
        ));
    }
    // One message-mode frame, gathered over ERROR_MORE_DATA reads.
    let mut reply = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let mut read = 0u32;
        // SAFETY: handle is a connected pipe; buf is writable for the call and
        // read is a valid out pointer; synchronous mode needs no OVERLAPPED.
        let got = unsafe { ReadFile(*handle, Some(&mut buf), Some(&raw mut read), None) };
        reply.extend_from_slice(&buf[..read as usize]);
        if reply.len() > SEER_FRAME_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Seer's reply is over its 64 KiB frame limit",
            ));
        }
        match got {
            Ok(()) => break,
            Err(err) if err.code() == ERROR_MORE_DATA.to_hresult() => {}
            Err(err) => return Err(io::Error::from_raw_os_error(err.code().0 & 0xFFFF)),
        }
    }
    String::from_utf8(reply)
        .map(|text| text.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Seer's reply isn't UTF-8"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Storage::FileSystem::{PIPE_ACCESS_INBOUND, ReadFile};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    use windows::core::Owned;

    use super::*;

    /// A pipe name no other test or process uses.
    fn unique_pipe() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!(
            r"\\.\pipe\arke-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// A server that takes one connection on `pipe` and returns every byte it reads. It has
    /// created the pipe when this returns.
    fn serve_once(pipe: &str) -> std::thread::JoinHandle<Vec<u8>> {
        let name = arke_core::wide(pipe);
        let (ready_tx, ready_rx) = flume::bounded(1);
        let server = std::thread::spawn(move || {
            // SAFETY: name is a NUL-terminated UTF-16 string valid for the call.
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(name.as_ptr()),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    1,
                    4096,
                    4096,
                    0,
                    None,
                )
            };
            assert!(handle != INVALID_HANDLE_VALUE, "pipe created");
            // SAFETY: CreateNamedPipeW returned a new handle that only this thread holds.
            let handle = unsafe { Owned::new(handle) };
            ready_tx.send(()).expect("the test is waiting");
            // A client that connected first makes this fail with ERROR_PIPE_CONNECTED: fine.
            // SAFETY: handle is a valid pipe HANDLE; synchronous mode needs no OVERLAPPED.
            let _ = unsafe { ConnectNamedPipe(*handle, None) };
            let mut got = Vec::new();
            let mut buf = [0u8; 256];
            loop {
                let mut read = 0u32;
                // SAFETY: buf is writable for the call; read is a valid out pointer.
                let ok = unsafe { ReadFile(*handle, Some(&mut buf), Some(&raw mut read), None) };
                if ok.is_err() || read == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..read as usize]);
            }
            drop(handle);
            got
        });
        ready_rx.recv().expect("the server is up");
        server
    }

    #[test]
    fn a_line_reaches_the_server_exactly_as_written() {
        let pipe = unique_pipe();
        let server = serve_once(&pipe);
        let line = "Toggle|C:\\q\\資料 夾\\a b.txt\r\n";
        send_line(&pipe, line, BUSY_WAIT).expect("sent");
        let got = server.join().expect("server ends");
        assert_eq!(String::from_utf8(got).expect("UTF-8"), line);
    }

    #[test]
    fn a_pipe_that_is_not_there_fails_at_once() {
        let pipe = unique_pipe();
        let started = Instant::now();
        let err = send_line(&pipe, "x\r\n", BUSY_WAIT).expect_err("no server");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "took {:?}",
            started.elapsed()
        );
    }
}
