use serde::Serialize;

const MAX_FRAME_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Running,
    WaitingInput,
    WaitingApproval,
    Exited,
}

#[derive(Default)]
pub struct Decoder {
    frame: Vec<u8>,
    in_frame: bool,
    escape: bool,
}

impl Decoder {
    pub fn feed<'a>(&'a mut self, bytes: &'a [u8]) -> impl Iterator<Item = AgentState> + 'a {
        bytes.iter().filter_map(|&byte| self.advance(byte))
    }

    fn advance(&mut self, byte: u8) -> Option<AgentState> {
        let escape = std::mem::replace(&mut self.escape, byte == 27);
        match (escape, byte) {
            (true, b']') => {
                self.frame.clear();
                self.in_frame = true;
            }
            (true, b'\\') | (false, 7) => {
                if std::mem::take(&mut self.in_frame) {
                    return parse(&self.frame);
                }
            }
            (false, 27) => {}
            (true, _) | (false, 0..=31 | 127) => self.in_frame = false,
            (false, _) if self.in_frame => {
                if self.frame.len() == MAX_FRAME_BYTES {
                    self.in_frame = false;
                } else {
                    self.frame.push(byte);
                }
            }
            _ => {}
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn buffer_capacity(&self) -> usize {
        self.frame.capacity()
    }
}

fn parse(frame: &[u8]) -> Option<AgentState> {
    let frame = std::str::from_utf8(frame).ok()?.strip_prefix("7501;")?;
    let (mut state, mut kind) = (None, None);
    for (name, value) in frame.split(':').filter_map(|part| part.split_once('=')) {
        match name {
            "state" if state.is_none() => state = Some(value),
            "kind" if kind.is_none() => kind = Some(value),
            "id" if !value.is_empty() => return None,
            "state" | "kind" => return None,
            _ => {}
        }
    }
    match (state?, kind) {
        ("working", _) => Some(AgentState::Running),
        ("blocked", Some("permission")) => Some(AgentState::WaitingApproval),
        ("blocked" | "idle" | "done" | "error", _) => Some(AgentState::WaitingInput),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_split_bel_and_st_terminated_frames() {
        let stream = b"hi\x1b]7501;state=working\x1b\\\x1b]7501;app=claude:state=blocked:kind=permission\x07\x1b]7501;state=blocked:kind=question\x1b\\";
        let mut decoder = Decoder::default();
        let states: Vec<_> = stream
            .iter()
            .flat_map(|byte| decoder.feed(&[*byte]).collect::<Vec<_>>())
            .collect();
        assert_eq!(
            states,
            [
                AgentState::Running,
                AgentState::WaitingApproval,
                AgentState::WaitingInput
            ]
        );
    }

    #[test]
    fn ignores_titles_child_records_and_overlong_frames() {
        let mut decoder = Decoder::default();
        assert_eq!(
            0,
            decoder
                .feed(b"\x1b]0;7501;state=working\x07\x1b]7501;state=working:id=child\x07")
                .count()
        );
        let mut frame = b"\x1b]7501;state=blocked:msg=".to_vec();
        frame.extend([b'a'; 3000]);
        frame.extend(b"\x07\x1b]7501;state=idle\x07");
        assert_eq!(
            decoder.feed(&frame).collect::<Vec<_>>(),
            [AgentState::WaitingInput]
        );
    }
}
