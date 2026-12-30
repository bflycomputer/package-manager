//! A stalled OSTree transfer can stay in poll until the server responds even
//! after GCancellable fires. Wake the transfer without killing the transaction
//! or interrupting its journal cleanup. Only the one-install CLI uses this.
use std::{
    collections::HashSet,
    fs,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

use libflatpak::gio::{self, prelude::CancellableExtManual};
use nix::{
    fcntl::{fcntl, FcntlArg},
    sys::socket::{
        getpeername, getsockopt, shutdown, sockopt, AddressFamily, Shutdown, SockType,
        SockaddrLike, SockaddrStorage,
    },
};

const FDS: &str = "/proc/self/fd";

pub(super) fn wake_downloads_on_cancel(cancel: &gio::Cancellable) -> Option<mpsc::Sender<()>> {
    // Protect sockets supplied by the caller, including protocol pipes backed
    // by TCP. Fail closed if we can't inventory the process before networking.
    let entries = fs::read_dir(FDS).ok()?;
    let mut inherited = HashSet::new();
    for entry in entries {
        let link = fs::read_link(entry.ok()?.path()).ok()?;
        if link.as_os_str().as_encoded_bytes().starts_with(b"socket:") {
            inherited.insert(link);
        }
    }
    let (done, stop) = mpsc::channel();
    cancel.connect_cancelled(move |_| {
        // libostree can retry a transfer even after its first socket wakes.
        // Stop as soon as the install returns, before journal recovery.
        std::thread::spawn(move || {
            while stop.recv_timeout(Duration::from_millis(100))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                wake_downloads(&inherited);
            }
        });
    });
    Some(done)
}

fn wake_downloads(inherited: &HashSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(FDS) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(fd) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(link) = fs::read_link(entry.path()) else {
            continue;
        };
        if !link.as_os_str().as_encoded_bytes().starts_with(b"socket:") || inherited.contains(&link)
        {
            continue;
        }
        // The transaction can close and reuse a descriptor concurrently. Pin
        // the socket first, then verify its identity on the private duplicate.
        let Ok(copy) = fcntl(fd, FcntlArg::F_DUPFD_CLOEXEC(3)) else {
            continue;
        };
        // SAFETY: F_DUPFD_CLOEXEC returned a new descriptor owned by us.
        let socket = unsafe { OwnedFd::from_raw_fd(copy) };
        if fs::read_link(format!("{FDS}/{copy}")).ok().as_ref() == Some(&link)
            && getsockopt(&socket, sockopt::SockType) == Ok(SockType::Stream)
            && matches!(
                getpeername::<SockaddrStorage>(copy)
                    .ok()
                    .and_then(|s| s.family()),
                Some(AddressFamily::Inet | AddressFamily::Inet6)
            )
        {
            let _ = shutdown(socket.as_raw_fd(), Shutdown::Both);
        }
    }
}
