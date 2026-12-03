use super::*;
use crate::git::DiffSummary;
use std::{ops::Range, sync::atomic::AtomicUsize};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as usize
    }
}

const SEED: u64 = 0x4ad9_78b9_e325_1b53;
const CASES: usize = 20_000;

struct Case {
    bytes: Range<usize>,
    states: Vec<AgentState>,
    result: &'static str,
}

fn generated_case(raw: &mut Vec<u8>, round: usize, rng: &mut Rng) -> Case {
    use AgentState::{Running, WaitingApproval, WaitingInput};
    const VALID: [(&[u8], AgentState); 4] = [
        (b"\x1b]7501;state=working\x07", Running),
        (b"\x1b]7501;state=idle\x1b\\", WaitingInput),
        (
            b"\x1b]7501;state=blocked:kind=permission\x1b\\",
            WaitingApproval,
        ),
        (b"\x1b]7501;state=blocked:kind=question\x07", WaitingInput),
    ];
    const MALFORMED: [&[u8]; 6] = [
        b"\x1b]7501;state=working\x1b\x1b\\",
        b"\x1b]7501;state=working:note=a\0b\x07",
        b"\x1b]7501;state=working:note=\xf0\x9f\x1b\\",
        b"\x1b]7501;state=working:state=idle\x1b\\",
        b"\x1b]7501;state=working:id=child\x07",
        b"\x1b]7501;state=working\x1b[31m\x07",
    ];
    let start = raw.len();
    let noise_len = rng.next() % 180;
    for _ in 0..noise_len {
        let byte = rng.next() as u8;
        raw.push(if byte == 27 { 0 } else { byte });
    }
    raw.extend_from_slice(MALFORMED[rng.next() % MALFORMED.len()]);
    let mut states = Vec::new();
    if round % 11 == 0 {
        // A fresh introducer cancels the incomplete outer string.
        raw.extend_from_slice(b"\x1b]7501;state=working:");
    }
    let count = if round % 127 == 0 {
        128
    } else {
        1 + rng.next() % 5
    };
    for offset in 0..count {
        let (bytes, expected) = VALID[rng.next().wrapping_add(offset) % VALID.len()];
        raw.extend_from_slice(bytes);
        states.push(expected);
    }
    if round % 31 == 0 {
        let head = b"7501;state=done:note=";
        raw.extend_from_slice(b"\x1b]");
        raw.extend_from_slice(head);
        let overflow = usize::from(round % 2 != 0);
        raw.resize(raw.len() + 2048 - head.len() + overflow, b'x');
        raw.push(7);
        if overflow == 0 {
            states.push(WaitingInput);
        }
    }
    if round % 509 == 0 {
        raw.extend_from_slice(b"\r\n");
        raw.resize(raw.len() + 100 * 1024, b'z');
    }
    // CAN cancels a malformed terminal control string before the visible tool result.
    raw.extend_from_slice(b"\x1b]unfinished\x18\r\n\x1b[32");
    let (tail, result) = match rng.next() % 4 {
        0 => (
            &b"\r\n$ cargo test\r\ntest result: ok. 1 passed; 0 failed\r\n"[..],
            "passed",
        ),
        1 => (
            &b"\r\n$ npm test\r\nTests: 1 failed, 2 passed, 3 total\r\n"[..],
            "failed",
        ),
        2 => (&b"\r\n$ pytest\r\ncollected 2 items\r\n"[..], "running"),
        _ => (
            &b"\r\n$ npm test\r\n1 optional download failed\r\n"[..],
            "idle",
        ),
    };
    raw.extend_from_slice(tail);
    Case {
        bytes: start..raw.len(),
        states,
        result,
    }
}

#[test]
fn fixed_seed_stream_properties_cover_20000_cases() {
    let started = Instant::now();
    let mut rng = Rng(SEED);
    let mut raw = Vec::new();
    let cases: Vec<_> = (0..CASES)
        .map(|round| generated_case(&mut raw, round, &mut rng))
        .collect();
    let raw = Arc::new(raw);
    let source = raw.clone();
    let flushed = Arc::new(AtomicUsize::new(0));
    let total_flushed = flushed.clone();
    let (batcher, worker) = OutputBatcher::spawn(
        1,
        OUTPUT_BATCH_WINDOW,
        OUTPUT_BATCH_MAX_BYTES,
        Arc::new(move |chunk| {
            assert_eq!(chunk.start, total_flushed.load(Ordering::Relaxed));
            assert_eq!(chunk.end, chunk.start + chunk.bytes.len());
            assert!(chunk.bytes.capacity() <= OUTPUT_BATCH_MAX_BYTES);
            assert_eq!(chunk.bytes, source[chunk.start..chunk.end]);
            total_flushed.store(chunk.end, Ordering::Relaxed);
        }),
    )
    .unwrap();

    let mut transcript = Transcript {
        start: 0,
        bytes: VecDeque::new(),
    };
    let mut decoder = Decoder::default();
    let mut osc_peak = 0;
    let mut pending_peak = 0;
    let mut state_count = 0;
    let mut split_rng = Rng(SEED ^ 0x94ba_27ca_108d_ebf3);
    for (round, case) in cases.iter().enumerate() {
        let mut status = Vec::new();
        let mut at = case.bytes.start;
        while at < case.bytes.end {
            let split = if round % 19 == 1 {
                1
            } else {
                [1, 2, 3, 7, 127, 8191, 100 * 1024][split_rng.next() % 7]
            };
            let end = (at + split).min(case.bytes.end);
            let piece = &raw[at..end];
            status.extend(decoder.feed(piece));
            assert_eq!(transcript.append(piece), at);
            batcher.push(at, piece);
            at = end;
        }
        assert_eq!(status, case.states, "OSC case {round}");
        state_count += status.len();
        osc_peak = osc_peak.max(decoder.buffer_capacity());
        pending_peak = pending_peak.max(batcher.state.lock().bytes.capacity());
        assert!(osc_peak <= 2048);
        assert!(pending_peak <= OUTPUT_BATCH_MAX_BYTES);
        assert!(transcript.bytes.capacity() <= TRANSCRIPT_BYTES);
        assert_eq!(transcript.start, at.saturating_sub(TRANSCRIPT_BYTES));
        assert_eq!(transcript.start + transcript.bytes.len(), at);
        let tail = String::from_utf8_lossy(&raw[case.bytes.clone()]);
        let summary = extract_tool_summary(Some(1), &tail, &DiffSummary::default(), None);
        assert_eq!(summary.test_status, case.result, "summary case {round}");
        assert!(summary.highlights.len() <= 1);
        assert!(
            summary
                .highlights
                .iter()
                .all(|line| line.chars().count() <= 120)
        );
    }
    batcher.close();
    worker.join().unwrap();
    assert_eq!(flushed.load(Ordering::Relaxed), raw.len());
    assert!(transcript.bytes.iter().eq(raw[transcript.start..].iter()));
    assert_eq!(transcript.bytes.capacity(), TRANSCRIPT_BYTES);

    // The same ring API must also handle a single read larger than the entire ring.
    let mut oversized = Transcript {
        start: 0,
        bytes: VecDeque::new(),
    };
    let two_caps = &raw[..TRANSCRIPT_BYTES * 2];
    assert_eq!(oversized.append(b"before"), 0);
    assert_eq!(oversized.append(two_caps), 6);
    assert_eq!(oversized.start, TRANSCRIPT_BYTES + 6);
    assert!(
        oversized
            .bytes
            .iter()
            .eq(two_caps[TRANSCRIPT_BYTES..].iter())
    );
    eprintln!(
        "byte-properties seed={SEED:#018x} cases={CASES} matching_states={state_count} exact_bytes={} osc_capacity={osc_peak} pending_batch_capacity={pending_peak} transcript_capacity={} elapsed_ms={}",
        raw.len(),
        transcript.bytes.capacity(),
        started.elapsed().as_millis()
    );
}
