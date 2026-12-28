use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf, duplex,
    split,
};
use tokio::sync::{mpsc, watch};
use tokio::time::sleep;

use crate::node::{Dial, Wire};
use crate::panel::Listener;

const BUFFER: usize = 64 * 1024;
const CHUNK: usize = 4096;
const FIRST_PORT: u16 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    There,
    Back,
}

#[derive(Clone, Debug, Default)]
struct State {
    frozen: bool,
    cut: bool,
    delay: Duration,
    there: Option<u64>,
    back: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Cable {
    state: Arc<watch::Sender<State>>,
    there: Arc<AtomicU64>,
    back: Arc<AtomicU64>,
}

impl Cable {
    pub fn between<A, B>(near: A, far: B) -> Self
    where
        A: AsyncRead + AsyncWrite + Send + 'static,
        B: AsyncRead + AsyncWrite + Send + 'static,
    {
        let cable = Self {
            state: Arc::new(watch::Sender::new(State::default())),
            there: Arc::default(),
            back: Arc::default(),
        };
        let (near_reader, near_writer) = split(near);
        let (far_reader, far_writer) = split(far);
        tokio::spawn(cable.clone().carry(near_reader, far_writer, Way::There));
        tokio::spawn(cable.clone().carry(far_reader, near_writer, Way::Back));
        cable
    }

    pub fn freeze(&self) {
        self.state.send_modify(|state| state.frozen = true);
    }

    pub fn thaw(&self) {
        self.state.send_modify(|state| state.frozen = false);
    }

    pub fn cut(&self) {
        self.state.send_modify(|state| state.cut = true);
    }

    pub fn cut_after(&self, way: Way, bytes: u64) {
        self.state.send_modify(|state| match way {
            Way::There => state.there = Some(bytes),
            Way::Back => state.back = Some(bytes),
        });
    }

    pub fn passed(&self, way: Way) -> u64 {
        self.counted(way).load(Ordering::Relaxed)
    }

    pub fn delay(&self, delay: Duration) {
        self.state.send_modify(|state| state.delay = delay);
    }

    fn counted(&self, way: Way) -> &AtomicU64 {
        match way {
            Way::There => &self.there,
            Way::Back => &self.back,
        }
    }

    async fn carry<A, B>(self, from: ReadHalf<A>, to: WriteHalf<B>, way: Way)
    where
        A: AsyncRead + AsyncWrite,
        B: AsyncRead + AsyncWrite,
    {
        let mut over = self.state.subscribe();
        tokio::select! {
            biased;
            _ = over.wait_for(|state| state.cut) => {}
            ended = self.pass(from, to, way) => {
                if let Err(error) = ended {
                    tracing::debug!(%error, "one way of a cable ended");
                }
            }
        }
    }

    async fn pass<A, B>(
        &self,
        mut from: ReadHalf<A>,
        mut to: WriteHalf<B>,
        way: Way,
    ) -> io::Result<()>
    where
        A: AsyncRead + AsyncWrite,
        B: AsyncRead + AsyncWrite,
    {
        let mut thawed = self.state.subscribe();
        let mut passed = 0_u64;
        let mut chunk = [0; CHUNK];
        loop {
            let mut read = from.read(&mut chunk).await?;
            let _ = thawed.wait_for(|state| !state.frozen).await;
            let state = self.state.borrow().clone();
            if !state.delay.is_zero() {
                sleep(state.delay).await;
            }
            if read == 0 {
                return to.shutdown().await;
            }
            let last = match way {
                Way::There => state.there,
                Way::Back => state.back,
            };
            if let Some(last) = last {
                let room = usize::try_from(last.saturating_sub(passed)).unwrap_or(usize::MAX);
                read = read.min(room);
            }
            to.write_all(&chunk[..read]).await?;
            to.flush().await?;
            passed += read as u64;
            self.counted(way).store(passed, Ordering::Relaxed);
            if last.is_some_and(|last| passed >= last) {
                self.cut();
            }
        }
    }
}

struct Inside {
    ports: HashMap<SocketAddr, mpsc::UnboundedSender<(DuplexStream, SocketAddr)>>,
    named: Vec<SocketAddr>,
    resolved: Vec<String>,
    next_port: u16,
    cables: Vec<Cable>,
}

#[derive(Clone)]
pub struct Net(Arc<Mutex<Inside>>);

impl Default for Net {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Inside {
            ports: HashMap::new(),
            named: Vec::new(),
            resolved: Vec::new(),
            next_port: FIRST_PORT,
            cables: Vec::new(),
        })))
    }
}

impl Net {
    pub fn listen(&self, address: SocketAddr) -> NetListener {
        let (dialled, accepted) = mpsc::unbounded_channel();
        let mut inside = self.inside();
        inside.ports.insert(address, dialled);
        if inside.named.is_empty() {
            inside.named.push(address);
        }
        NetListener(accepted)
    }

    pub fn name(&self, addresses: &[SocketAddr]) {
        self.inside().named = addresses.to_vec();
    }

    pub fn resolved(&self) -> Vec<String> {
        self.inside().resolved.clone()
    }

    pub fn cables(&self) -> Vec<Cable> {
        self.inside().cables.clone()
    }

    pub fn from(&self, address: IpAddr) -> Arc<dyn Dial> {
        Arc::new(NetDial {
            net: self.clone(),
            address,
        })
    }

    pub fn connect(&self, from: IpAddr, to: SocketAddr) -> io::Result<DuplexStream> {
        let mut inside = self.inside();
        let port = inside.next_port;
        inside.next_port = port.wrapping_add(1).max(FIRST_PORT);
        let (near, near_end) = duplex(BUFFER);
        let (far, far_end) = duplex(BUFFER);
        inside
            .ports
            .get(&to)
            .and_then(|port_of| port_of.send((far, SocketAddr::new(from, port))).ok())
            .ok_or(io::ErrorKind::ConnectionRefused)?;
        inside.cables.push(Cable::between(near_end, far_end));
        Ok(near)
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct NetListener(mpsc::UnboundedReceiver<(DuplexStream, SocketAddr)>);

impl Listener for NetListener {
    type Io = DuplexStream;

    async fn accept(&mut self) -> io::Result<(DuplexStream, SocketAddr)> {
        match self.0.recv().await {
            Some(accepted) => Ok(accepted),
            None => std::future::pending().await,
        }
    }
}

struct NetDial {
    net: Net,
    address: IpAddr,
}

#[async_trait]
impl Dial for NetDial {
    async fn resolve(&self, name: &str) -> io::Result<Vec<SocketAddr>> {
        let mut inside = self.net.inside();
        inside.resolved.push(name.to_owned());
        Ok(inside.named.clone())
    }

    async fn connect(&self, address: SocketAddr) -> io::Result<Box<dyn Wire>> {
        Ok(Box::new(self.net.connect(self.address, address)?))
    }
}

#[cfg(test)]
mod tests {
    use tokio::runtime::Handle;
    use tokio::time::{Instant, timeout};

    use super::*;

    const LONG: Duration = Duration::from_secs(3600);

    async fn carried(way: Way, prepare: impl FnOnce(&Cable)) -> (usize, Duration) {
        let (mut near, near_end) = duplex(BUFFER);
        let (mut far, far_end) = duplex(BUFFER);
        let cable = Cable::between(near_end, far_end);
        prepare(&cable);
        let began = Instant::now();
        let (from, to) = match way {
            Way::There => (&mut near, &mut far),
            Way::Back => (&mut far, &mut near),
        };
        from.write_all(&[7; 10_000]).await.unwrap();
        from.shutdown().await.unwrap();
        let mut got = Vec::new();
        let _ = timeout(LONG, to.read_to_end(&mut got)).await;
        (got.len(), began.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_left_of_a_cable_whose_ends_were_closed() {
        let (mut near, near_end) = duplex(BUFFER);
        let (mut far, far_end) = duplex(BUFFER);
        let _cable = Cable::between(near_end, far_end);
        for end in [&mut near, &mut far] {
            end.shutdown().await.unwrap();
        }
        for end in [&mut near, &mut far] {
            assert_eq!(end.read(&mut [0; 1]).await.unwrap(), 0);
        }
        sleep(Duration::from_secs(1)).await;
        assert_eq!(Handle::current().metrics().num_alive_tasks(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cable_cuts_at_the_byte_it_was_told_delays_and_freezes_without_an_end() {
        for way in [Way::There, Way::Back] {
            assert_eq!(carried(way, |_| {}).await, (10_000, Duration::ZERO));
            for at in [0, 1, 4096, 5000, 9_999] {
                let (got, _) = carried(way, |cable| cable.cut_after(way, at)).await;
                assert_eq!(got as u64, at);
            }
            assert_eq!(carried(way, Cable::cut).await.0, 0);
            assert_eq!(carried(way, Cable::freeze).await, (0, LONG));
            let (got, took) = carried(way, |cable| cable.delay(Duration::from_secs(1))).await;
            assert_eq!((got, took.as_secs()), (10_000, 4));
        }
    }
}
