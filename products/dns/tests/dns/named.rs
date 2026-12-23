use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const HEADER: usize = 12;

#[derive(Default)]
struct Served {
    serials: HashMap<String, u32>,
    silent: bool,
}

pub(crate) struct Named {
    address: String,
    served: Arc<Mutex<Served>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Named {
    pub(crate) fn start() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a socket for the fake named");
        socket
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("a read timeout");
        let address = socket.local_addr().expect("its address").to_string();
        let served = Arc::new(Mutex::new(Served::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let served = Arc::clone(&served);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let mut buffer = [0u8; 512];
                while !stop.load(Ordering::Relaxed) {
                    let Ok((size, from)) = socket.recv_from(&mut buffer) else {
                        continue;
                    };
                    let reply = {
                        let served = served.lock().unwrap_or_else(PoisonError::into_inner);
                        answer(&buffer[..size], &served)
                    };
                    if let Some(reply) = reply {
                        socket.send_to(&reply, from).expect("the reply is sent");
                    }
                }
            })
        };
        Self {
            address,
            served,
            stop,
            thread: Some(thread),
        }
    }

    pub(crate) fn address(&self) -> &str {
        &self.address
    }

    pub(crate) fn serve(&self, name: &str, serial: u32) {
        self.lock().serials.insert(name.to_owned(), serial);
    }

    pub(crate) fn silence(&self, silent: bool) {
        self.lock().silent = silent;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Served> {
        self.served.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Named {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("the fake named stops");
        }
    }
}

fn answer(query: &[u8], served: &Served) -> Option<Vec<u8>> {
    if served.silent {
        return None;
    }
    let mut labels = Vec::new();
    let mut at = HEADER;
    loop {
        let size = usize::from(*query.get(at)?);
        if size == 0 {
            break;
        }
        labels.push(String::from_utf8_lossy(query.get(at + 1..at + 1 + size)?).into_owned());
        at += size + 1;
    }
    let question = query.get(HEADER..at + 5)?;
    let mut reply = query.get(..2)?.to_vec();
    match served.serials.get(&labels.join(".")) {
        Some(serial) => {
            reply.extend_from_slice(&[0x84, 0, 0, 1, 0, 1, 0, 0, 0, 0]);
            reply.extend_from_slice(question);
            reply.extend_from_slice(&[0xc0, 0x0c, 0, 6, 0, 1, 0, 0, 0x0e, 0x10, 0, 22, 0, 0]);
            reply.extend_from_slice(&serial.to_be_bytes());
            reply.extend_from_slice(&[0; 16]);
        }
        None => {
            reply.extend_from_slice(&[0x80, 0x05, 0, 1, 0, 0, 0, 0, 0, 0]);
            reply.extend_from_slice(question);
        }
    }
    Some(reply)
}
