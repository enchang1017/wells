use std::sync::Arc;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const MAX_OSC8_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Osc8Event {
    Text(Vec<u8>),
    Open(Arc<str>),
    Close,
}

#[derive(Debug, Default)]
pub struct Osc8Scanner {
    carry: Vec<u8>,
}

enum Step {
    Plain,
    Incomplete,
    Sequence { end: usize, event: Osc8Event },
}

impl Osc8Scanner {
    pub fn scan(&mut self, bytes: &[u8]) -> Vec<Osc8Event> {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut text_start = 0;
        let mut i = 0;
        while i < buf.len() {
            if buf[i] != ESC {
                i += 1;
                continue;
            }
            match classify(&buf, i) {
                Step::Plain => i += 1,
                Step::Incomplete => {
                    self.carry = buf[i..].to_vec();
                    buf.truncate(i);
                    break;
                }
                Step::Sequence { end, event } => {
                    push_text(&mut events, &buf[text_start..i]);
                    events.push(event);
                    i = end;
                    text_start = end;
                }
            }
        }
        push_text(&mut events, &buf[text_start.min(buf.len())..]);
        events
    }
}

fn push_text(events: &mut Vec<Osc8Event>, bytes: &[u8]) {
    if !bytes.is_empty() {
        events.push(Osc8Event::Text(bytes.to_vec()));
    }
}

fn classify(buf: &[u8], start: usize) -> Step {
    let header = &buf[start..buf.len().min(start + 4)];
    let expected = [ESC, b']', b'8', b';'];
    if header != &expected[..header.len()] {
        return Step::Plain;
    }
    if header.len() < expected.len() {
        return Step::Incomplete;
    }
    let body_start = start + 4;
    match find_terminator(buf, body_start) {
        Some((body_end, end)) => Step::Sequence {
            end,
            event: event_from_body(&buf[body_start..body_end]),
        },
        None if buf.len() - start > MAX_OSC8_BYTES => Step::Plain,
        None => Step::Incomplete,
    }
}

fn find_terminator(buf: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < buf.len() {
        match buf[i] {
            BEL => return Some((i, i + 1)),
            ESC if buf.get(i + 1) == Some(&b'\\') => return Some((i, i + 2)),
            _ => i += 1,
        }
    }
    None
}

fn event_from_body(body: &[u8]) -> Osc8Event {
    let uri = body
        .iter()
        .position(|&b| b == b';')
        .map_or(&body[..0], |idx| &body[idx + 1..]);
    let uri = String::from_utf8_lossy(uri);
    let uri = uri.trim();
    if uri.is_empty() {
        Osc8Event::Close
    } else {
        Osc8Event::Open(Arc::from(uri))
    }
}
