use std::iter;

use zeroize::Zeroizing;

use crate::crypto::{KEY_LEN, Key};

// https://github.com/bitcoin/bips/blob/master/bip-0173.mediawiki
const LETTERS: [u8; 32] = *b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GENERATOR: [u32; 5] = [
    0x3b6a_57b2,
    0x2650_8e6d,
    0x1ea1_19fa,
    0x3d42_33dd,
    0x2a14_62b3,
];
const DATA: usize = 52;
const CHECK: usize = 6;

pub(crate) fn encode(prefix: &str, key: &Key) -> Zeroizing<String> {
    let mut symbols = Zeroizing::new([0u8; DATA + CHECK]);
    let mut held = Zeroizing::new(0u32);
    let mut bits = 0;
    let mut bytes = key.iter();
    for symbol in &mut symbols[..DATA] {
        if bits < 5 {
            *held = (*held << 8) | u32::from(bytes.next().copied().unwrap_or(0));
            bits += 8;
        }
        bits -= 5;
        *symbol = (*held >> bits) as u8 & 31;
    }
    let check = checksum(prefix, &symbols[..]) ^ 1;
    for (at, symbol) in symbols[DATA..].iter_mut().enumerate() {
        *symbol = (check >> (5 * (CHECK - 1 - at))) as u8 & 31;
    }

    let letters = letters(prefix);
    let mut text = Zeroizing::new(String::with_capacity(prefix.len() + 1 + DATA + CHECK));
    text.push_str(prefix);
    text.push('1');
    for symbol in symbols.iter() {
        text.push(char::from(letters[usize::from(*symbol)]));
    }
    text
}

pub(crate) fn decode(prefix: &str, text: &str) -> Option<Key> {
    let data = text.strip_prefix(prefix)?.strip_prefix('1')?;
    if data.len() != DATA + CHECK {
        return None;
    }
    let letters = letters(prefix);
    let mut symbols = Zeroizing::new([0u8; DATA + CHECK]);
    for (symbol, byte) in symbols.iter_mut().zip(data.bytes()) {
        let at = letters.iter().position(|letter| *letter == byte)?;
        *symbol = u8::try_from(at).ok()?;
    }
    if checksum(prefix, &symbols[..]) != 1 {
        return None;
    }

    let mut key = Key::new([0; KEY_LEN]);
    let mut held = Zeroizing::new(0u32);
    let mut bits = 0;
    let mut data = symbols[..DATA].iter();
    for byte in key.iter_mut() {
        while bits < 8 {
            *held = (*held << 5) | u32::from(*data.next()?);
            bits += 5;
        }
        bits -= 8;
        *byte = (*held >> bits) as u8;
    }
    let padding = *held & ((1 << bits) - 1);
    (padding == 0).then_some(key)
}

fn letters(prefix: &str) -> [u8; 32] {
    let mut letters = LETTERS;
    if prefix.bytes().any(|byte| byte.is_ascii_uppercase()) {
        letters.make_ascii_uppercase();
    }
    letters
}

fn checksum(prefix: &str, symbols: &[u8]) -> u32 {
    let prefix = prefix.bytes().map(|byte| byte.to_ascii_lowercase());
    prefix
        .clone()
        .map(|byte| byte >> 5)
        .chain(iter::once(0))
        .chain(prefix.map(|byte| byte & 31))
        .chain(symbols.iter().copied())
        .fold(1, |sum, value| {
            let top = sum >> 25;
            let shifted = ((sum & 0x01ff_ffff) << 5) ^ u32::from(value);
            GENERATOR
                .iter()
                .enumerate()
                .filter(|(bit, _)| (top >> bit) & 1 == 1)
                .fold(shifted, |sum, (_, word)| sum ^ word)
        })
}
