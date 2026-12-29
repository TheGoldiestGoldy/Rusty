// SPDX-License-Identifier: GPL-3.0-or-later
//! Message sockets between the app, its helper and the engine process.

use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    time::{Duration, Instant},
};

/// Longest payload of one message.
pub(super) const PAYLOAD: usize = 60 * 1024;

/// What every message starts with. The meaning of the numbers depends on `kind`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Head {
    pub kind: u32,
    pub value: i32,
    /// Comes back in the answer.
    pub id: u64,
    pub stream: u64,
    pub handler: usize,
    pub shared: usize,
}

impl Head {
    pub fn new(kind: u32, id: u64) -> Self {
        Self {
            kind,
            id,
            ..Self::default()
        }
    }
}

pub(super) struct Message {
    pub head: Head,
    pub payload: Vec<u8>,
    pub socket: Option<Socket>,
}

/// One end of a connected pair. Keeps message borders and order, and reports
/// when the other end is gone.
#[derive(Debug)]
pub(super) struct Socket(OwnedFd);

impl AsRawFd for Socket {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

#[repr(C, align(8))]
struct Control([u8; 64]);

impl Socket {
    pub fn pair() -> io::Result<(Self, Self)> {
        let mut ends = [0; 2];
        // SAFETY: writes two new descriptors into `ends`, which each become
        // the only owner of one.
        unsafe {
            if libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
                0,
                ends.as_mut_ptr(),
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok((
                Self(OwnedFd::from_raw_fd(ends[0])),
                Self(OwnedFd::from_raw_fd(ends[1])),
            ))
        }
    }

    pub fn send(&self, head: Head, payload: &[u8], socket: Option<&Self>) -> io::Result<()> {
        self.send_until(
            head,
            payload,
            socket,
            Instant::now() + Duration::from_secs(2),
        )
    }

    pub fn send_until(
        &self,
        head: Head,
        payload: &[u8],
        socket: Option<&Self>,
        deadline: Instant,
    ) -> io::Result<()> {
        if payload.len() > PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "engine message is too long",
            ));
        }
        let mut parts = [
            libc::iovec {
                iov_base: (&raw const head).cast_mut().cast(),
                iov_len: size_of::<Head>(),
            },
            libc::iovec {
                iov_base: payload.as_ptr().cast_mut().cast(),
                iov_len: payload.len(),
            },
        ];
        let mut control = Control([0; 64]);
        // SAFETY: `message` points only at locals and at `payload`, which all
        // outlive the call. The control buffer is aligned for `cmsghdr` and
        // larger than the one descriptor written into it.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = parts.as_mut_ptr();
            message.msg_iovlen = parts.len();
            if let Some(socket) = socket {
                message.msg_control = control.0.as_mut_ptr().cast();
                message.msg_controllen = libc::CMSG_SPACE(size_of::<RawFd>() as u32) as usize;
                let entry = libc::CMSG_FIRSTHDR(&message);
                (*entry).cmsg_level = libc::SOL_SOCKET;
                (*entry).cmsg_type = libc::SCM_RIGHTS;
                (*entry).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as usize;
                libc::CMSG_DATA(entry)
                    .cast::<RawFd>()
                    .write_unaligned(socket.as_raw_fd());
            }
            loop {
                // SEQPACKET enqueues the entire packet (and descriptor) or none.
                if libc::sendmsg(
                    self.as_raw_fd(),
                    &message,
                    libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
                ) >= 0
                {
                    return Ok(());
                }
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::Interrupted => {}
                    io::ErrorKind::WouldBlock => {
                        if !poll([self.as_raw_fd()], libc::POLLOUT, Some(deadline))?[0] {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                    }
                    _ => return Err(error),
                }
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
            }
        }
    }

    /// The next message, or `None` once the other end is gone.
    pub fn receive(&self) -> io::Result<Option<Message>> {
        let mut head = Head::default();
        let mut payload = vec![0_u8; PAYLOAD];
        let mut parts = [
            libc::iovec {
                iov_base: (&raw mut head).cast(),
                iov_len: size_of::<Head>(),
            },
            libc::iovec {
                iov_base: payload.as_mut_ptr().cast(),
                iov_len: payload.len(),
            },
        ];
        let mut control = Control([0; 64]);
        // SAFETY: as in `send`; the kernel writes at most the given lengths.
        // Every bit pattern is a valid `Head`. A received descriptor is new in
        // this process and gets exactly one owner.
        let (length, socket) = unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = parts.as_mut_ptr();
            message.msg_iovlen = parts.len();
            message.msg_control = control.0.as_mut_ptr().cast();
            message.msg_controllen = control.0.len();
            let length =
                retry(|| libc::recvmsg(self.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC))?;
            // Linux installs complete descriptors even if it truncates the
            // packet. Take ownership of all of them before rejecting it.
            let mut invalid = message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0;
            let mut socket = None;
            let mut entry = libc::CMSG_FIRSTHDR(&message);
            while !entry.is_null() {
                if (*entry).cmsg_level == libc::SOL_SOCKET && (*entry).cmsg_type == libc::SCM_RIGHTS
                {
                    let bytes = (*entry).cmsg_len - libc::CMSG_LEN(0) as usize;
                    let descriptors = libc::CMSG_DATA(entry).cast::<RawFd>();
                    for i in 0..bytes / size_of::<RawFd>() {
                        let fd = OwnedFd::from_raw_fd(descriptors.add(i).read_unaligned());
                        invalid |= socket.replace(Self(fd)).is_some();
                    }
                }
                entry = libc::CMSG_NXTHDR(&message, entry);
            }
            if invalid {
                return Err(io::ErrorKind::InvalidData.into());
            }
            (length, socket)
        };
        if length < size_of::<Head>() {
            // An ordinary message always has a head, so this is the end.
            return Ok(None);
        }
        payload.truncate(length - size_of::<Head>());
        Ok(Some(Message {
            head,
            payload,
            socket,
        }))
    }
}

/// Wait until one of `descriptors` can be read or is closed. Returns which
/// ones, or all `false` after `limit`.
pub(super) fn wait<const N: usize>(
    descriptors: [RawFd; N],
    limit: Option<Duration>,
) -> io::Result<[bool; N]> {
    poll(descriptors, libc::POLLIN, limit.map(|d| Instant::now() + d))
}

fn poll<const N: usize>(
    descriptors: [RawFd; N],
    events: libc::c_short,
    deadline: Option<Instant>,
) -> io::Result<[bool; N]> {
    let mut polled = descriptors.map(|fd| libc::pollfd {
        fd,
        events,
        revents: 0,
    });
    loop {
        let millis = deadline.map_or(-1, |end| {
            let left = end.saturating_duration_since(Instant::now());
            left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
        });
        // SAFETY: `polled` is a valid array of the given length.
        if unsafe { libc::poll(polled.as_mut_ptr(), N as libc::nfds_t, millis) } >= 0 {
            return Ok(polled.map(|entry| entry.revents != 0));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Ok([false; N]);
        }
    }
}

#[cfg(test)]
#[test]
fn truncated_packets_and_extra_descriptors_are_rejected_without_leaks() {
    let (writer, reader) = Socket::pair().unwrap();
    for (extra, count) in [(1, 1), (0, 2), (0, 20)] {
        let (lent, peer) = Socket::pair().unwrap();
        let mut bytes = vec![0_u8; size_of::<Head>() + PAYLOAD + extra];
        let mut part = libc::iovec {
            iov_base: bytes.as_mut_ptr().cast(),
            iov_len: bytes.len(),
        };
        let mut control = [0_u64; 16];
        // SAFETY: the aligned control buffer holds the header and up to 20
        // copies of a live descriptor. Both buffers outlive sendmsg.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &raw mut part;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            let size = (count * size_of::<RawFd>()) as u32;
            message.msg_controllen = libc::CMSG_SPACE(size) as usize;
            let entry = libc::CMSG_FIRSTHDR(&message);
            (*entry).cmsg_level = libc::SOL_SOCKET;
            (*entry).cmsg_type = libc::SCM_RIGHTS;
            (*entry).cmsg_len = libc::CMSG_LEN(size) as usize;
            for i in 0..count {
                libc::CMSG_DATA(entry)
                    .cast::<RawFd>()
                    .add(i)
                    .write_unaligned(lent.as_raw_fd());
            }
            assert_eq!(
                libc::sendmsg(writer.as_raw_fd(), &message, libc::MSG_NOSIGNAL),
                bytes.len() as isize
            );
        }
        drop(lent);
        assert!(
            matches!(reader.receive(), Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );
        assert_eq!(
            wait([peer.as_raw_fd()], Some(Duration::from_secs(1))).unwrap(),
            [true]
        );
        assert!(peer.receive().unwrap().is_none());
    }
}
#[cfg(test)]
#[test]
fn a_full_socket_times_out_or_delivers_one_whole_packet_when_drained() {
    let (writer, reader) = Socket::pair().unwrap();
    let packet = vec![3; PAYLOAD];
    let mut sent = 0;
    loop {
        match writer.send_until(Head::new(1, sent), &packet, None, Instant::now()) {
            Ok(()) => sent += 1,
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                break;
            }
        }
    }
    let drain = std::thread::spawn(move || {
        for id in 0..=sent {
            let message = reader.receive().unwrap().unwrap();
            assert_eq!(message.head.id, id);
            assert_eq!(message.payload, vec![3; PAYLOAD]);
        }
    });
    writer.send(Head::new(1, sent), &packet, None).unwrap();
    drain.join().unwrap();
}

fn retry(mut call: impl FnMut() -> isize) -> io::Result<usize> {
    loop {
        let result = call();
        if result >= 0 {
            return Ok(result as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
