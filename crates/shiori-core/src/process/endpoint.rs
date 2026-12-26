//! Local channel endpoints (Unix sockets / Windows named pipes) and optional
//! loopback TCP listeners for remote deployments.

use std::io;
use std::net::{SocketAddr, TcpListener as StdTcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use shiori_api::Channel;

use crate::process::error::{StartupError, StartupErrorKind};
use crate::process::shutdown::Shutdown;

pub fn endpoint_path(runtime_dir: &Path, channel: Channel) -> PathBuf {
    match channel {
        Channel::Data => runtime_dir.join(if cfg!(windows) {
            "data.pipe"
        } else {
            "data.sock"
        }),
        Channel::Admin => runtime_dir.join(if cfg!(windows) {
            "admin.pipe"
        } else {
            "admin.sock"
        }),
    }
}

pub fn tcp_descriptor_path(runtime_dir: &Path, channel: Channel) -> PathBuf {
    runtime_dir.join(match channel {
        Channel::Data => "data.tcp",
        Channel::Admin => "admin.tcp",
    })
}

fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Admin => "admin",
        Channel::Data => "data",
    }
}

pub fn write_tcp_descriptor(
    runtime_dir: &Path,
    channel: Channel,
    addr: SocketAddr,
) -> io::Result<()> {
    let contents = format!("{addr}\n");
    crate::storage::fsutil::write_atomic_private(
        &tcp_descriptor_path(runtime_dir, channel),
        contents.as_bytes(),
    )
}

pub fn remove_tcp_descriptor(runtime_dir: &Path, channel: Channel) {
    let path = tcp_descriptor_path(runtime_dir, channel);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            crate::process::log::warn(
                "tcp_descriptor_remove_failed",
                &[
                    (
                        "channel",
                        serde_json::Value::String(channel_name(channel).to_string()),
                    ),
                    ("detail", serde_json::Value::String(error.to_string())),
                ],
            );
        }
    }
}

pub fn cleanup_endpoints(runtime_dir: &Path) {
    for channel in [Channel::Admin, Channel::Data] {
        remove_endpoint(runtime_dir, channel);
    }
}

/// Refuses non-loopback TCP binds unless the operator explicitly opted in.
/// Core does not terminate TLS itself; non-loopback use must sit behind a TLS
/// terminating proxy, SSH tunnel or other protected transport.
pub fn check_bind_security(addr: SocketAddr, channel: Channel) -> Result<(), StartupError> {
    if addr.ip().is_loopback() {
        return Ok(());
    }
    let allowed = std::env::var("SHIORI_ALLOW_REMOTE_BIND")
        .map(|value| value.trim() == "1")
        .unwrap_or(false);
    if allowed {
        return Ok(());
    }
    Err(StartupError::new(
        StartupErrorKind::Permission,
        format!(
            "refusing to bind {} endpoint to non-loopback address {}: set SHIORI_ALLOW_REMOTE_BIND=1 and protect the transport with a TLS proxy, SSH tunnel or equivalent",
            channel_name(channel),
            addr
        ),
    ))
}

pub struct TcpListener {
    listener: StdTcpListener,
    addr: SocketAddr,
}

impl TcpListener {
    pub fn bind(addr: SocketAddr) -> io::Result<Self> {
        let listener = StdTcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, addr })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn accept(&self, shutdown: &Shutdown) -> Option<Stream> {
        use std::time::Duration;
        loop {
            match self.listener.accept() {
                Ok((stream, _peer)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    return Some(Stream::Tcp(stream));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if shutdown.is_requested() {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    if shutdown.is_requested() {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

pub enum Listener {
    Local(imp::Listener),
    Tcp(TcpListener),
}

impl Listener {
    pub fn bind_local(runtime_dir: &Path, channel: Channel, library_id: &str) -> io::Result<Self> {
        Ok(Listener::Local(bind_local_listener(
            runtime_dir,
            channel,
            library_id,
        )?))
    }

    pub fn bind_tcp(addr: SocketAddr) -> io::Result<Self> {
        Ok(Listener::Tcp(TcpListener::bind(addr)?))
    }

    pub fn tcp_addr(&self) -> Option<SocketAddr> {
        match self {
            Listener::Local(_) => None,
            Listener::Tcp(listener) => Some(listener.local_addr()),
        }
    }

    pub fn accept(&self, shutdown: &Shutdown) -> Option<Stream> {
        match self {
            Listener::Local(listener) => listener.accept(shutdown).map(Stream::Local),
            Listener::Tcp(listener) => listener.accept(shutdown),
        }
    }
}

pub enum Stream {
    Local(imp::Stream),
    Tcp(TcpStream),
}

impl Stream {
    pub fn is_tcp(&self) -> bool {
        matches!(self, Stream::Tcp(_))
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Stream::Local(stream) => stream.set_read_timeout(timeout),
            Stream::Tcp(stream) => stream.set_read_timeout(timeout),
        }
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Stream::Local(stream) => stream.set_write_timeout(timeout),
            Stream::Tcp(stream) => stream.set_write_timeout(timeout),
        }
    }
}

impl Stream {
    /// Non-blocking peer liveness probe used by long-poll requests so a
    /// disconnected client does not keep a server thread and request alive.
    #[cfg(unix)]
    pub fn peer_closed(&self) -> bool {
        use std::os::unix::io::AsRawFd;
        let fd = match self {
            Stream::Local(stream) => stream.raw_fd(),
            Stream::Tcp(stream) => stream.as_raw_fd(),
        };
        let mut byte = 0u8;
        // SAFETY: `fd` is owned by the stream for the duration of this call and
        // the one-byte buffer lives across the non-blocking peek.
        let read = unsafe {
            libc::recv(
                fd,
                &mut byte as *mut u8 as *mut libc::c_void,
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        if read == 0 {
            return true;
        }
        if read < 0 {
            let error = io::Error::last_os_error();
            return matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            );
        }
        false
    }

    #[cfg(not(unix))]
    pub fn peer_closed(&self) -> bool {
        false
    }
}

impl io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Local(stream) => stream.read(buf),
            Stream::Tcp(stream) => stream.read(buf),
        }
    }
}

impl io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Local(stream) => stream.write(buf),
            Stream::Tcp(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Local(stream) => stream.flush(),
            Stream::Tcp(stream) => stream.flush(),
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::fs;
    use std::io::{self, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::time::Duration;

    use shiori_api::Channel;

    use crate::process::shutdown::Shutdown;

    pub fn cleanup_stale(runtime_dir: &Path) -> io::Result<()> {
        for channel in [Channel::Admin, Channel::Data] {
            let path = super::endpoint_path(runtime_dir, channel);
            match fs::symlink_metadata(&path) {
                Ok(_) => {
                    if UnixStream::connect(&path).is_ok() {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("runtime endpoint {} is already in use", path.display()),
                        ));
                    }
                    match fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub struct Listener {
        listener: UnixListener,
    }

    impl Listener {
        pub fn bind(runtime_dir: &Path, channel: Channel) -> io::Result<Self> {
            let path = super::endpoint_path(runtime_dir, channel);
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(Self { listener })
        }

        pub fn accept(&self, shutdown: &Shutdown) -> Option<Stream> {
            loop {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        return Some(Stream { inner: stream });
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if shutdown.is_requested() {
                            return None;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        if shutdown.is_requested() {
                            return None;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        }
    }

    pub fn remove_endpoint(runtime_dir: &Path, channel: Channel) {
        let path = super::endpoint_path(runtime_dir, channel);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                crate::process::log::warn(
                    "endpoint_remove_failed",
                    &[
                        (
                            "channel",
                            serde_json::Value::String(channel_name(channel).to_string()),
                        ),
                        ("detail", serde_json::Value::String(error.to_string())),
                    ],
                );
            }
        }
    }

    pub struct Stream {
        inner: UnixStream,
    }

    impl Stream {
        pub fn raw_fd(&self) -> std::os::unix::io::RawFd {
            use std::os::unix::io::AsRawFd;
            self.inner.as_raw_fd()
        }

        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.inner.set_read_timeout(timeout)
        }

        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.inner.set_write_timeout(timeout)
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buf)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.inner.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    fn channel_name(channel: Channel) -> &'static str {
        match channel {
            Channel::Admin => "admin",
            Channel::Data => "data",
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::time::Duration;

    use shiori_api::Channel;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    use crate::process::shutdown::Shutdown;

    fn channel_name(channel: Channel) -> &'static str {
        match channel {
            Channel::Admin => "admin",
            Channel::Data => "data",
        }
    }

    fn pipe_name(library_id: &str, channel: Channel) -> String {
        // Restored libraries keep the same library_id, so pipe names also need
        // a per-bind instance token to keep concurrent Cores on different
        // runtime directories isolated.
        let instance = uuid::Uuid::new_v4().simple();
        format!(
            r"\\.\pipe\shiori-{library_id}-{}-{instance}",
            channel_name(channel)
        )
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn cleanup_stale(runtime_dir: &Path) -> io::Result<()> {
        for channel in [Channel::Admin, Channel::Data] {
            let descriptor = super::endpoint_path(runtime_dir, channel);
            match fs::remove_file(&descriptor) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub struct Listener {
        pipe_name: String,
    }

    impl Listener {
        pub fn bind(runtime_dir: &Path, channel: Channel, library_id: &str) -> io::Result<Self> {
            let pipe_name = pipe_name(library_id, channel);
            let descriptor = super::endpoint_path(runtime_dir, channel);
            let contents = format!("{pipe_name}\n");
            crate::storage::fsutil::write_atomic_private(&descriptor, contents.as_bytes())?;
            Ok(Self {
                pipe_name: pipe_name.clone(),
            })
        }

        pub fn accept(&self, shutdown: &Shutdown) -> Option<Stream> {
            loop {
                if shutdown.is_requested() {
                    return None;
                }
                let name = wide(&self.pipe_name);
                let handle = unsafe {
                    CreateNamedPipeW(
                        name.as_ptr(),
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_BYTE
                            | PIPE_READMODE_BYTE
                            | PIPE_WAIT
                            | PIPE_REJECT_REMOTE_CLIENTS,
                        PIPE_UNLIMITED_INSTANCES,
                        64 * 1024,
                        64 * 1024,
                        0,
                        std::ptr::null(),
                    )
                };
                if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                    if shutdown.is_requested() {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
                if connected == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                        unsafe {
                            CloseHandle(handle);
                        }
                        if shutdown.is_requested() {
                            return None;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                }
                if shutdown.is_requested() {
                    unsafe {
                        CloseHandle(handle);
                    }
                    return None;
                }
                return Some(Stream { handle });
            }
        }
    }

    pub fn remove_endpoint(runtime_dir: &Path, channel: Channel) {
        let descriptor = super::endpoint_path(runtime_dir, channel);
        let _ = fs::remove_file(descriptor);
    }

    pub struct Stream {
        handle: HANDLE,
    }

    impl Stream {
        pub fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }

        pub fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
    }

    unsafe impl Send for Stream {}

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut read: u32 = 0;
            let len = buf.len().min(u32::MAX as usize) as u32;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    buf.as_mut_ptr(),
                    len,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(read as usize)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut written: u32 = 0;
            let len = buf.len().min(u32::MAX as usize) as u32;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    buf.as_ptr(),
                    len,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Stream {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

pub fn cleanup_stale(runtime_dir: &Path) -> io::Result<()> {
    imp::cleanup_stale(runtime_dir)?;
    // Stale TCP descriptors refer to a previous process; remove them before
    // binding so discovery never sees an old address.
    for channel in [Channel::Admin, Channel::Data] {
        let path = tcp_descriptor_path(runtime_dir, channel);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub fn remove_endpoint(runtime_dir: &Path, channel: Channel) {
    imp::remove_endpoint(runtime_dir, channel);
    remove_tcp_descriptor(runtime_dir, channel);
}

#[cfg(unix)]
fn bind_local_listener(
    runtime_dir: &Path,
    channel: Channel,
    _library_id: &str,
) -> io::Result<imp::Listener> {
    imp::Listener::bind(runtime_dir, channel)
}

#[cfg(windows)]
fn bind_local_listener(
    runtime_dir: &Path,
    channel: Channel,
    library_id: &str,
) -> io::Result<imp::Listener> {
    imp::Listener::bind(runtime_dir, channel, library_id)
}

#[cfg(unix)]
pub fn bind_listener(
    runtime_dir: &Path,
    channel: Channel,
    library_id: &str,
) -> io::Result<Listener> {
    Listener::bind_local(runtime_dir, channel, library_id)
}

#[cfg(windows)]
pub fn bind_listener(
    runtime_dir: &Path,
    channel: Channel,
    library_id: &str,
) -> io::Result<Listener> {
    Listener::bind_local(runtime_dir, channel, library_id)
}
