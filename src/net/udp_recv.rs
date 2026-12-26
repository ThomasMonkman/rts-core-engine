//! Receiving from a UDP socket with a wait: `recv_from` that gives up after
//! a while, without a socket read timeout on Windows.
//!
//! Windows can finish a timed-out `recvfrom` after the call has returned: a
//! packet that arrives just as the timeout (`SO_RCVTIMEO`) expires has its
//! result (an `IO_STATUS_BLOCK`: status 0 and the packet's length) written
//! into the call's old stack frame, over whatever the thread keeps there by
//! then. The network thread waits 2 ms at a time, so it met this now and
//! then: `STATUS_ACCESS_VIOLATION` in the lock it takes next (CI's crash
//! dumps of 24 and 25 December 2026). So there the socket never blocks:
//! an empty one is waited on with `WSAPoll`, and no receive is ever left
//! pending.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

/// A UDP socket whose [`recv_from`](Self::recv_from) waits at most `wait`.
pub struct TimedUdp {
    socket: UdpSocket,
    #[cfg(windows)]
    wait: Duration,
}

impl TimedUdp {
    #[cfg(not(windows))]
    pub fn new(socket: UdpSocket, wait: Duration) -> io::Result<TimedUdp> {
        socket.set_read_timeout(Some(wait))?;
        Ok(TimedUdp { socket })
    }

    /// (A send that finds the socket's buffer full fails too, where it
    /// would have waited: the link sends the packet again, as a lost one.)
    #[cfg(windows)]
    pub fn new(socket: UdpSocket, wait: Duration) -> io::Result<TimedUdp> {
        socket.set_nonblocking(true)?;
        Ok(TimedUdp { socket, wait })
    }

    /// The next packet; `WouldBlock` or `TimedOut` when none came in time.
    #[cfg(not(windows))]
    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.socket.recv_from(buf)
    }

    /// The next packet; `WouldBlock` or `TimedOut` when none came in time.
    #[cfg(windows)]
    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        match self.socket.recv_from(buf) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            done => return done,
        }
        self.wait_readable()?;
        self.socket.recv_from(buf)
    }

    /// Waits for a packet or an error to read, at most `wait`.
    #[cfg(windows)]
    fn wait_readable(&self) -> io::Result<()> {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, SOCKET, WSAGetLastError, WSAPOLLFD, WSAPoll};
        let mut fd = WSAPOLLFD { fd: self.socket.as_raw_socket() as SOCKET, events: POLLRDNORM, revents: 0 };
        let millis = i32::try_from(self.wait.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: `fd` is one valid entry, for a socket `self` keeps open.
        match unsafe { WSAPoll(&mut fd, 1, millis) } {
            0 => Err(io::ErrorKind::TimedOut.into()),
            // SAFETY: reads this thread's last socket error.
            n if n < 0 => Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() })),
            _ => Ok(()),
        }
    }
}

impl std::ops::Deref for TimedUdp {
    type Target = UdpSocket;

    fn deref(&self) -> &UdpSocket {
        &self.socket
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn pair(wait: Duration) -> (TimedUdp, UdpSocket) {
        let rx = TimedUdp::new(UdpSocket::bind("127.0.0.1:0").unwrap(), wait).unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.connect(rx.local_addr().unwrap()).unwrap();
        (rx, tx)
    }

    #[test]
    fn gives_up_when_nothing_comes() {
        let (rx, _tx) = pair(Duration::from_millis(30));
        let start = Instant::now();
        let e = rx.recv_from(&mut [0; 16]).unwrap_err();
        assert!(matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut), "{e:?}");
        assert!(start.elapsed() >= Duration::from_millis(10), "it waited ({:?})", start.elapsed());
    }

    /// Packets sent about as far apart as the wait, so many arrive just as
    /// it ends: each comes out once, whole and in order. (With a read
    /// timeout, Windows wrote over the receiving thread's stack here.)
    #[test]
    fn packets_arriving_as_the_wait_ends_all_come_out() {
        const PACKETS: u32 = 400;
        let (rx, tx) = pair(Duration::from_millis(2));
        let sender = std::thread::spawn(move || {
            for i in 0..PACKETS {
                std::thread::sleep(Duration::from_micros(1700 + u64::from(i % 7) * 100));
                tx.send(&i.to_le_bytes()).unwrap();
            }
        });
        let (mut next, mut buf, start) = (0, [0; 64], Instant::now());
        while next < PACKETS {
            assert!(start.elapsed() < Duration::from_secs(60), "only {next} packets came");
            if let Ok((n, _)) = rx.recv_from(&mut buf) {
                assert_eq!(buf[..n], next.to_le_bytes());
                next += 1;
            }
        }
        sender.join().unwrap();
    }
}
