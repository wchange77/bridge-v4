use std::{hint::black_box, time::Instant};

#[path = "blake2b.rs"]
mod blake2b;

mod sign {
    include!("hex.rs");
}

fn main() {
    assert_eq!(blake2b::digest(b"abc"), concat!(
        "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1",
        "7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923",
    ));
    const MIB: usize = 1024 * 1024;
    let input: Vec<_> = (0u8..=255).cycle().take(8 * MIB).collect();
    let count = 64;
    black_box(blake2b::digest(&input));
    let start = Instant::now();
    for _ in 0..count {
        black_box(blake2b::digest(black_box(&input)));
    }
    let seconds = start.elapsed().as_secs_f64();
    let mib = (input.len() * count) / MIB;
    println!(r#"{{"mib":{mib},"elapsed_s":{seconds:.6},"mib_s":{:.3}}}"#, mib as f64 / seconds);
}
