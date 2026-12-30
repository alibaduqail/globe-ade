use std::collections::VecDeque;

pub(super) const MAX_HISTORY: usize = 512 * 1024;

#[derive(Default)]
pub(in crate::terminal) struct History {
    bytes: VecDeque<u8>,
    prefix: Sequence,
}

impl History {
    pub(in crate::terminal) fn clear(&mut self) {
        // The next read may still be part of a control sequence.
        for byte in self.bytes.drain(..) {
            self.prefix.advance(byte);
        }
    }

    pub(in crate::terminal) fn append(&mut self, text: &str) {
        let excess = (self.bytes.len() + text.len()).saturating_sub(MAX_HISTORY);
        let old = excess.min(self.bytes.len());
        let mut incoming = text.bytes();
        for byte in self
            .bytes
            .drain(..old)
            .chain(incoming.by_ref().take(excess - old))
        {
            self.prefix.advance(byte);
        }
        self.bytes.extend(incoming);
    }

    pub(in crate::terminal) fn tail(&self, budget: usize) -> String {
        if budget == 0 {
            return String::new();
        }
        let mut state = self.prefix;
        let mut bytes = self.bytes.iter().copied().peekable();
        for byte in bytes.by_ref().take(self.bytes.len().saturating_sub(budget)) {
            state.advance(byte);
        }
        while let Some(byte) = bytes.next_if(|b| b & 0xc0 == 0x80) {
            state.advance(byte);
        }

        // Match retainedTerminalHistory in packages/contracts/src/terminal.ts.
        // Strip the clipped sequence, keeping CSI controls already executed
        // and a fresh ESC sequence unless it just terminates the old string.
        let mut output = Vec::with_capacity(bytes.len());
        while state != Sequence::Ground
            && let Some(byte) = bytes.next()
        {
            if byte == 0x1b {
                if bytes.next_if_eq(&b'\\').is_none() {
                    output.push(byte);
                }
                break;
            }
            if state == Sequence::Csi && byte < 0x10 {
                output.push(byte);
            }
            state.advance(byte);
            if state == Sequence::Ground && byte >= 0x80 {
                if matches!(byte, 0x84 | 0x85 | 0x88 | 0x8d) {
                    output.extend([0x1b, byte - 0x40]);
                }
                let mut stray = 0;
                while bytes.next_if(|b| b & 0xc0 == 0x80).is_some() {
                    stray += 1;
                }
                let room = budget.saturating_sub(output.len() + bytes.len());
                for _ in 0..stray.min(room / 3) {
                    output.extend_from_slice("�".as_bytes());
                }
            }
        }
        output.extend(bytes);
        String::from_utf8(output).unwrap_or_default()
    }
}

// DCS, SOS, PM and APC all leave the string on the same input. Outside
// ground and OSC, UTF-8 continuation bytes can act as C1 controls.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Sequence {
    #[default]
    Ground,
    Escape,
    Intermediate,
    Csi,
    Osc,
    ControlString,
}

impl Sequence {
    fn advance(&mut self, byte: u8) {
        use Sequence::*;
        *self = match (*self, byte) {
            (_, 0x1b) => Escape,
            (Ground, _) | (_, 0x18 | 0x1a) | (Osc, 0x07) => Ground,
            (Osc, _) | (_, 0x9d) | (Escape, b']') => Osc,
            (_, 0x9b) | (Escape, b'[') => Csi,
            (_, 0x90 | 0x98 | 0x9e | 0x9f) | (Escape, b'P' | b'X' | b'^' | b'_') => ControlString,
            (Escape, 0x20..=0x2f) => Intermediate,
            (_, 0x80..=0x9f) | (Escape | Intermediate, 0x30..=0x7e) | (Csi, 0x40..=0x7e) => Ground,
            _ => *self,
        };
    }
}
