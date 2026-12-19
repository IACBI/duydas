//! A queue of samples between one thread that writes and one that reads, without locks: what an
//! audio callback, which must not wait, passes samples through.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

struct Shared {
    /// A power of two of them, as bits.
    samples: Box<[AtomicU32]>,
    /// How many were ever written and read; they wrap around.
    written: AtomicUsize,
    read: AtomicUsize,
}

impl Shared {
    fn slot(&self, position: usize) -> &AtomicU32 {
        &self.samples[position & (self.samples.len() - 1)]
    }
}

/// The end that writes.
pub(crate) struct Producer(Arc<Shared>);

/// The end that reads.
pub(crate) struct Consumer(Arc<Shared>);

/// A queue of at least `capacity` samples.
pub(crate) fn ring(capacity: usize) -> (Producer, Consumer) {
    let shared = Arc::new(Shared {
        samples: (0..capacity.next_power_of_two())
            .map(|_| AtomicU32::new(0))
            .collect(),
        written: AtomicUsize::new(0),
        read: AtomicUsize::new(0),
    });
    (Producer(Arc::clone(&shared)), Consumer(shared))
}

impl Producer {
    /// Writes as many of `samples` as fit, and says how many.
    pub(crate) fn push(&mut self, samples: &[f32]) -> usize {
        self.write(samples.len(), |i| samples[i])
    }

    /// Writes up to `count` zeros, as many as fit, and says how many.
    pub(crate) fn push_silence(&mut self, count: usize) -> usize {
        self.write(count, |_| 0.0)
    }

    /// How many samples wait to be read.
    pub(crate) fn len(&self) -> usize {
        let written = self.0.written.load(Ordering::Relaxed);
        written.wrapping_sub(self.0.read.load(Ordering::Acquire))
    }

    /// How many samples fit now.
    pub(crate) fn free(&self) -> usize {
        self.0.samples.len() - self.len()
    }

    fn write(&mut self, count: usize, sample: impl Fn(usize) -> f32) -> usize {
        let count = count.min(self.free());
        let written = self.0.written.load(Ordering::Relaxed);
        for i in 0..count {
            let slot = self.0.slot(written.wrapping_add(i));
            slot.store(sample(i).to_bits(), Ordering::Relaxed);
        }
        // What is written shows to the reader only with this.
        let end = written.wrapping_add(count);
        self.0.written.store(end, Ordering::Release);
        count
    }
}

impl Consumer {
    /// Reads into `out` as many samples as there are, and says how many. The rest of `out`
    /// stays as it was.
    pub(crate) fn pop(&mut self, out: &mut [f32]) -> usize {
        let count = out.len().min(self.len());
        let read = self.0.read.load(Ordering::Relaxed);
        for (i, sample) in out[..count].iter_mut().enumerate() {
            let slot = self.0.slot(read.wrapping_add(i));
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        // The slots are the writer's again only with this.
        let end = read.wrapping_add(count);
        self.0.read.store(end, Ordering::Release);
        count
    }

    /// How many samples wait to be read.
    pub(crate) fn len(&self) -> usize {
        let written = self.0.written.load(Ordering::Acquire);
        written.wrapping_sub(self.0.read.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_come_out_as_they_went_in() {
        let (mut to, mut from) = ring(6);
        assert_eq!(to.free(), 8);
        assert_eq!(to.push(&[1.0, 2.0, 3.0]), 3);
        assert_eq!((to.len(), from.len(), to.free()), (3, 3, 5));
        let mut out = [9.0; 4];
        assert_eq!(from.pop(&mut out), 3);
        assert_eq!(out, [1.0, 2.0, 3.0, 9.0]);
        assert_eq!(from.pop(&mut out), 0);
        // Around the end, and no more than fit.
        assert_eq!(to.push(&[4.0; 7]), 7);
        assert_eq!(to.push_silence(3), 1);
        assert_eq!(to.push(&[5.0]), 0);
        let mut out = [9.0; 9];
        assert_eq!(from.pop(&mut out), 8);
        assert_eq!(out, [4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 0.0, 9.0]);
    }

    #[test]
    fn the_counts_wrap_around() {
        let (mut to, mut from) = ring(8);
        for count in [&to.0.written, &to.0.read] {
            count.store(usize::MAX - 2, Ordering::Relaxed);
        }
        assert_eq!(to.push(&[1.0, 2.0, 3.0, 4.0, 5.0]), 5);
        assert_eq!((to.len(), to.free()), (5, 3));
        let mut out = [0.0; 5];
        assert_eq!(from.pop(&mut out), 5);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn two_threads_pass_samples_in_order() {
        const COUNT: usize = 1_000_000;
        let (mut to, mut from) = ring(64);
        let writer = std::thread::spawn(move || {
            let mut next = 0;
            while next < COUNT {
                let piece: Vec<f32> = (next..COUNT.min(next + 1 + next % 50))
                    .map(|i| i as f32)
                    .collect();
                next += to.push(&piece);
                std::thread::yield_now();
            }
        });
        let mut next = 0;
        let mut out = [0.0; 37];
        while next < COUNT {
            let count = from.pop(&mut out);
            for &sample in &out[..count] {
                assert_eq!(sample, next as f32);
                next += 1;
            }
            std::thread::yield_now();
        }
        writer.join().expect("the writer");
        assert_eq!(from.len(), 0);
    }
}
