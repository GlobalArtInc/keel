pub(crate) struct Room {
    left: usize,
    pub cut: bool,
}

impl Room {
    pub(crate) fn new(bytes: usize) -> Self {
        Self {
            left: bytes,
            cut: false,
        }
    }

    pub(crate) fn text(&mut self, text: &str, cap: usize) -> String {
        let mut shown = clean(text, cap);
        self.cut |= shown.len() > self.left;
        while shown.len() > self.left {
            shown.pop();
        }
        self.spend(shown.len());
        shown
    }

    pub(crate) fn spend(&mut self, bytes: usize) {
        self.left = self.left.saturating_sub(bytes);
    }
}

pub fn clean(text: &str, cap: usize) -> String {
    text.trim()
        .chars()
        .filter(|sign| !turns_text(*sign))
        .take(cap)
        .map(|sign| if sign.is_control() { ' ' } else { sign })
        .collect()
}

fn turns_text(sign: char) -> bool {
    matches!(
        sign,
        '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}'
    )
}
