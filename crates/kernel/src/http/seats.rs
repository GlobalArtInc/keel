use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const SHARE: usize = 8;
const NETWORK: u128 = u128::MAX << 64;

#[derive(Clone, Debug)]
pub(super) struct Seats(Arc<Mutex<Room>>);

#[derive(Debug)]
struct Room {
    total: usize,
    per_address: usize,
    share: Option<usize>,
    taken: usize,
    held: HashMap<IpAddr, usize>,
}

#[derive(Debug)]
pub(super) struct Seat {
    seats: Seats,
    place: IpAddr,
}

impl Seats {
    pub(super) fn new(total: usize, per_address: usize) -> Self {
        Self::over(total, per_address, None)
    }

    pub(super) fn shrinking(total: usize, per_address: usize) -> Self {
        Self::over(total, per_address, Some(SHARE))
    }

    fn over(total: usize, per_address: usize, share: Option<usize>) -> Self {
        Self(Arc::new(Mutex::new(Room {
            total,
            per_address,
            share,
            taken: 0,
            held: HashMap::new(),
        })))
    }

    pub(super) fn seat(&self, address: IpAddr) -> Option<Seat> {
        let place = place(address);
        self.room().take(place).then(|| Seat {
            seats: self.clone(),
            place,
        })
    }

    fn room(&self) -> MutexGuard<'_, Room> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Room {
    fn take(&mut self, place: IpAddr) -> bool {
        let counted = !place.is_loopback();
        let free = self.total.saturating_sub(self.taken);
        let limit = match self.share {
            Some(share) if counted => self.per_address.min((free / share).max(1)),
            _ => self.per_address,
        };
        let held = self.held.get(&place).copied().unwrap_or_default();
        if held >= limit || (counted && free == 0) {
            return false;
        }
        self.held.insert(place, held + 1);
        self.taken += usize::from(counted);
        true
    }

    fn leave(&mut self, place: IpAddr) {
        let Entry::Occupied(mut held) = self.held.entry(place) else {
            return;
        };
        if *held.get() > 1 {
            *held.get_mut() -= 1;
        } else {
            held.remove();
        }
        if !place.is_loopback() {
            self.taken = self.taken.saturating_sub(1);
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.seats.room().leave(self.place);
    }
}

pub(super) fn place(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        address if address.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & NETWORK)),
        address => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    fn all(seats: &Seats, address: IpAddr) -> Vec<Seat> {
        std::iter::from_fn(|| seats.seat(address)).collect()
    }

    #[test]
    fn the_share_of_an_address_shrinks_and_a_newcomer_enters_until_the_last_place() {
        let seats = Seats::shrinking(512, 64);
        let held: Vec<Vec<Seat>> = (0..=u8::MAX)
            .map(|last| all(&seats, IpAddr::from([203, 0, 113, last])))
            .take_while(|held| !held.is_empty())
            .collect();
        let shares: Vec<usize> = held.iter().map(Vec::len).collect();
        assert_eq!(shares.iter().sum::<usize>(), 512, "{shares:?}");
        assert_eq!(shares[0], 57, "{shares:?}");
        assert!(shares.is_sorted_by(|one, next| one >= next), "{shares:?}");
        assert_eq!(shares.last(), Some(&1), "{shares:?}");

        let newcomer = ip("198.51.100.7");
        assert!(seats.seat(newcomer).is_none(), "every place is taken");
        let mut near = all(&seats, ip("127.0.0.1"));
        assert_eq!(near.len(), 64);
        assert!(seats.seat(ip("::1")).is_none(), "loopback is one address");
        near.pop();
        assert!(seats.seat(ip("::1")).is_some(), "its place is free again");
        drop(held);
        assert_eq!(all(&seats, newcomer).len(), 57);
        assert_eq!(seats.room().taken, 0);
        assert_eq!(seats.room().held.len(), 1, "only loopback is left");
    }

    #[test]
    fn without_a_share_an_address_takes_its_own_limit_and_no_more_to_the_last_place() {
        let seats = Seats::new(16, 4);
        let held: Vec<Vec<Seat>> = (1..=4)
            .map(|last| all(&seats, IpAddr::from([203, 0, 113, last])))
            .collect();
        assert!(held.iter().all(|held| held.len() == 4), "{held:?}");
        assert!(seats.seat(ip("198.51.100.7")).is_none());
        assert_eq!(all(&seats, ip("127.0.0.1")).len(), 4);
    }

    #[test]
    fn a_network_of_ipv6_and_a_mapped_ipv4_address_are_one_address() {
        let seats = Seats::new(512, 1);
        let _network = seats.seat(ip("2001:db8:0:1::1")).expect("a place");
        assert!(seats.seat(ip("2001:db8:0:1:ffff::2")).is_none());
        assert!(seats.seat(ip("2001:db8:0:2::1")).is_some());
        let _mapped = seats.seat(ip("::ffff:203.0.113.5")).expect("a place");
        assert!(seats.seat(ip("203.0.113.5")).is_none());
        assert!(seats.seat(ip("203.0.113.6")).is_some());
    }
}
