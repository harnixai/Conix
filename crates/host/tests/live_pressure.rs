//! Bounded queue saturation, independently runnable without a model or an instance.
use port::{Event, NoticeLevel, link::ServerFrame};
use std::time::{Duration, Instant};

#[test]
#[ignore = "stress"]
fn bounded_queue_stays_ordered_under_repeated_overflow() {
    let seconds = std::env::var("LIVE_PRESSURE_SECONDS")
        .map(|s| s.parse::<u64>().unwrap())
        .unwrap_or(1800);
    assert!((1..=86400).contains(&seconds));
    let started = Instant::now();
    let mut frames = 0_u64;
    let frame = |i: usize| ServerFrame::Event {
        event: Event::Notice {
            level: NoticeLevel::Info,
            text: i.to_string(),
        },
    };
    while started.elapsed() < Duration::from_secs(seconds) {
        let (sink, mut rx) = host::Sink::channel();
        assert_eq!(rx.max_capacity(), 1024);
        for seq in 0..1024 {
            sink.send(frame(seq)).unwrap();
        }
        assert!(sink.send(frame(1024)).is_err());
        assert_eq!(rx.len(), 1024);
        for seq in 0..1024 {
            let ServerFrame::Event {
                event: Event::Notice { text, .. },
            } = rx.try_recv().unwrap()
            else {
                panic!("wrong event")
            };
            assert_eq!(text, seq.to_string());
        }
        frames += 1024;
        std::thread::sleep(Duration::from_millis(125));
    }
    println!("LIVE_FRAMES={frames}");
}
