use std::{
    fs::File,
    io::{self, Write},
    thread,
};

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use super::{Pressure, Stop};

const STALL_TRIGGER: &[u8] = b"some 200000 2000000\n";
const RECOVERY: Timespec = Timespec { tv_sec: 30, tv_nsec: 0 };

pub(super) fn start(sender: async_channel::Sender<Pressure>) -> io::Result<Stop> {
    let (stop, shutdown) = Stop::pair()?;
    thread::Builder::new().name("memory-pressure".into()).spawn(move || {
        if let Err(error) = watch(shutdown, sender) {
            eprintln!("无法监听系统内存压力：{error}");
        }
    })?;
    Ok(stop)
}

fn watch(shutdown: Stop, sender: async_channel::Sender<Pressure>) -> io::Result<()> {
    let mut memory = File::options().read(true).write(true).open("/proc/pressure/memory")?;
    memory.write_all(STALL_TRIGGER)?;
    let mut elevated = false;
    loop {
        let mut fds = [
            PollFd::new(&memory, PollFlags::PRI),
            PollFd::new(&shutdown, PollFlags::IN),
        ];
        let next = match poll(&mut fds, elevated.then_some(&RECOVERY)) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
            Ok(0) => false,
            Ok(_) if !fds[1].revents().is_empty() => break,
            Ok(_) if fds[0].revents().contains(PollFlags::PRI) => true,
            Ok(_) => return Err(io::Error::other("系统内存压力监听已断开")),
        };
        if next != elevated {
            elevated = next;
            let change = if elevated {
                Pressure::Elevated
            } else {
                Pressure::Normal
            };
            if sender.try_send(change).is_err() {
                break;
            }
        }
    }
    Ok(())
}
