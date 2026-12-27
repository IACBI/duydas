//! Measures writing and reading a chat message as an event, and what the largest list a client
//! can send takes in memory.
//!
//! ```text
//! cargo run --release -p duydas-proto --example messages
//! ```

#![allow(clippy::print_stdout)]

use std::hint::black_box;
use std::time::Instant;

use duydas_proto::Message;
use duydas_proto::v1::{
    ChannelPosition, ClientFrame, ClientFrameKind, Event, EventKind, Hello, MessageCreated,
    ServerFrame, ServerFrameKind,
};

const TEXT: &str = "Yarın akşam sekizde sesli kanalda buluşalım mı? Yeni sürümü birlikte deneriz.";
const ROUNDS: u32 = 1_000_000;

/// The median of 9 times, in nanoseconds for each round.
fn time(mut work: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..9)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..ROUNDS {
                work();
            }
            start.elapsed().as_secs_f64() * 1e9 / f64::from(ROUNDS)
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn main() {
    let frame = ServerFrame {
        kind: Some(ServerFrameKind::Event(Event {
            channel_id: 1 << 40,
            sequence: 123_456,
            kind: Some(EventKind::MessageCreated(MessageCreated {
                author_id: 1 << 41,
                created_at_ms: 1_797_926_400_123,
                content: TEXT.into(),
                send_id: vec![0xa5; 16],
                author_name: "ada".into(),
                reply_to: 0,
                files: Vec::new(),
            })),
        })),
    };
    let bytes = frame.encode();
    println!("{} bytes of text in a frame of {}", TEXT.len(), bytes.len());
    println!(
        "writing it: {:.0} ns",
        time(|| drop(black_box(black_box(&frame).encode())))
    );
    println!(
        "reading it: {:.0} ns",
        time(|| drop(black_box(ServerFrame::decode(black_box(&bytes)))))
    );

    // Empty entries, two bytes each: as many as fit in 64 KiB.
    let hello = ClientFrame {
        kind: Some(ClientFrameKind::Hello(Hello {
            positions: vec![ChannelPosition::default(); 32 * 1024 - 4],
            ..Hello::default()
        })),
    };
    let bytes = hello.encode();
    let start = Instant::now();
    let Ok(ClientFrame {
        kind: Some(ClientFrameKind::Hello(hello)),
    }) = ClientFrame::decode(&bytes)
    else {
        panic!("a hello");
    };
    let took = start.elapsed();
    println!(
        "{} bytes of empty entries: {} bytes in memory, read in {took:.0?}",
        bytes.len(),
        hello.positions.capacity() * size_of::<ChannelPosition>()
    );
}
