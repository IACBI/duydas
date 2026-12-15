//! A fast Fourier transform for the sizes voice works in: 20 ms at 48 kHz is 960 samples, which
//! is 2⁶·3·5, so the transform is mixed-radix (radices 4, 2, 3 and 5, and any other factor the
//! slow way).
//!
//! Plans are made once; complex transforms work in their output, and real ones in scratch space
//! of their own. A transform allocates nothing, unless its size has a prime factor over 64.

use std::f64::consts::TAU;
use std::ops::{Add, Mul, Sub};

#[cfg(test)]
mod tests;

/// A complex number of two `f32`s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Complex {
    pub(crate) re: f32,
    pub(crate) im: f32,
}

impl Complex {
    pub(crate) const ZERO: Complex = Complex { re: 0.0, im: 0.0 };

    pub(crate) fn new(re: f32, im: f32) -> Self {
        Complex { re, im }
    }

    /// e^(-iθ), as the forward transform's twiddles are.
    fn twiddle(turns: f64) -> Self {
        let angle = -TAU * turns;
        Complex::new(angle.cos() as f32, angle.sin() as f32)
    }

    pub(crate) fn conj(self) -> Self {
        Complex::new(self.re, -self.im)
    }

    /// |z|².
    pub(crate) fn norm(self) -> f32 {
        self.re * self.re + self.im * self.im
    }

    pub(crate) fn scale(self, by: f32) -> Self {
        Complex::new(self.re * by, self.im * by)
    }

    /// z·(-i).
    fn times_minus_i(self) -> Self {
        Complex::new(self.im, -self.re)
    }
}

impl Add for Complex {
    type Output = Complex;
    fn add(self, other: Complex) -> Complex {
        Complex::new(self.re + other.re, self.im + other.im)
    }
}

impl Sub for Complex {
    type Output = Complex;
    fn sub(self, other: Complex) -> Complex {
        Complex::new(self.re - other.re, self.im - other.im)
    }
}

impl Mul for Complex {
    type Output = Complex;
    fn mul(self, other: Complex) -> Complex {
        Complex::new(
            self.re * other.re - self.im * other.im,
            self.re * other.im + self.im * other.re,
        )
    }
}

/// One pass of the transform: combines `radix` transforms of `span` points into one of
/// `span · radix`.
#[derive(Debug)]
struct Stage {
    radix: usize,
    span: usize,
    /// W^(q·k) for q in 1..radix and k in 0..span, k-major.
    twiddles: Vec<Complex>,
    /// The radix's roots of unity, for radices without a butterfly of their own.
    roots: Vec<Complex>,
}

/// A forward complex transform of one size, unscaled: X[k] = Σ x[j]·e^(-2πi·jk/n).
#[derive(Debug)]
pub(crate) struct Fft {
    n: usize,
    /// Where each point of the input goes before the passes, which then work in place.
    order: Vec<usize>,
    stages: Vec<Stage>,
}

impl Fft {
    /// A plan for `n` points.
    ///
    /// # Panics
    ///
    /// If `n` is 0.
    pub(crate) fn new(n: usize) -> Self {
        assert!(n > 0, "a transform of no points");
        let radices = factor(n);
        // Digit reversal: the last pass splits the input by its radix, each part is split by
        // the radix of the pass before, and so on down to the first.
        let mut order = vec![0];
        for &radix in radices.iter().rev() {
            let span = order.len();
            order = (0..radix)
                .flat_map(|q| order.iter().map(move |&t| q + radix * t))
                .collect();
            debug_assert_eq!(order.len(), span * radix);
        }
        let mut stages = Vec::new();
        let mut span = 1;
        for &radix in radices.iter().rev() {
            let size = span * radix;
            let twiddles = (0..span)
                .flat_map(|k| {
                    (1..radix).map(move |q| Complex::twiddle((q * k) as f64 / size as f64))
                })
                .collect();
            let roots = if radix > 5 {
                (0..radix)
                    .map(|q| Complex::twiddle(q as f64 / radix as f64))
                    .collect()
            } else {
                Vec::new()
            };
            stages.push(Stage {
                radix,
                span,
                twiddles,
                roots,
            });
            span = size;
        }
        Fft { n, order, stages }
    }

    /// The forward transform of `input` into `output`; both hold `n` points.
    ///
    /// # Panics
    ///
    /// If either is not `n` points long.
    pub(crate) fn forward(&self, input: &[Complex], output: &mut [Complex]) {
        assert_eq!(input.len(), self.n, "input of the wrong size");
        assert_eq!(output.len(), self.n, "output of the wrong size");
        for (out, &from) in output.iter_mut().zip(&self.order) {
            *out = input[from];
        }
        for stage in &self.stages {
            self.pass(stage, output);
        }
    }

    fn pass(&self, stage: &Stage, data: &mut [Complex]) {
        let Stage {
            radix,
            span,
            ref twiddles,
            ref roots,
        } = *stage;
        let size = span * radix;
        for block in data.chunks_exact_mut(size) {
            for k in 0..span {
                let w = &twiddles[k * (radix - 1)..(k + 1) * (radix - 1)];
                match radix {
                    2 => {
                        let a = block[k];
                        let b = block[span + k] * w[0];
                        block[k] = a + b;
                        block[span + k] = a - b;
                    }
                    3 => {
                        // cos(2π/3) and sin(2π/3).
                        const C: f32 = -0.5;
                        const S: f32 = 0.866_025_4;
                        let a = block[k];
                        let b = block[span + k] * w[0];
                        let c = block[2 * span + k] * w[1];
                        let sum = b + c;
                        let diff = (b - c).times_minus_i().scale(S);
                        let mid = a + sum.scale(C);
                        block[k] = a + sum;
                        block[span + k] = mid + diff;
                        block[2 * span + k] = mid - diff;
                    }
                    4 => {
                        let a = block[k];
                        let b = block[span + k] * w[0];
                        let c = block[2 * span + k] * w[1];
                        let d = block[3 * span + k] * w[2];
                        let (ac, ac_) = (a + c, a - c);
                        let (bd, bd_) = (b + d, (b - d).times_minus_i());
                        block[k] = ac + bd;
                        block[span + k] = ac_ + bd_;
                        block[2 * span + k] = ac - bd;
                        block[3 * span + k] = ac_ - bd_;
                    }
                    5 => {
                        // cos and sin of 2π/5 and 4π/5.
                        const C1: f32 = 0.309_017;
                        const C2: f32 = -0.809_017;
                        const S1: f32 = 0.951_056_5;
                        const S2: f32 = 0.587_785_24;
                        let a = block[k];
                        let b = block[span + k] * w[0];
                        let c = block[2 * span + k] * w[1];
                        let d = block[3 * span + k] * w[2];
                        let e = block[4 * span + k] * w[3];
                        let (be, be_) = (b + e, (b - e).times_minus_i());
                        let (cd, cd_) = (c + d, (c - d).times_minus_i());
                        let m1 = a + be.scale(C1) + cd.scale(C2);
                        let m2 = a + be.scale(C2) + cd.scale(C1);
                        let n1 = be_.scale(S1) + cd_.scale(S2);
                        let n2 = be_.scale(S2) - cd_.scale(S1);
                        block[k] = a + be + cd;
                        block[span + k] = m1 + n1;
                        block[2 * span + k] = m2 + n2;
                        block[3 * span + k] = m2 - n2;
                        block[4 * span + k] = m1 - n1;
                    }
                    _ => butterfly(block, span, k, w, roots),
                }
            }
        }
    }
}

/// A butterfly of any radix, as a small DFT, for factors with no butterfly of their own. Sizes
/// with such factors are supported, not fast: voice uses none, a radix over 64 allocates, and
/// the error grows with the square root of the radix (3·10⁻⁶ of the largest bin at 4,099).
fn butterfly(block: &mut [Complex], span: usize, k: usize, w: &[Complex], roots: &[Complex]) {
    let radix = roots.len();
    let mut inputs = [Complex::ZERO; 64];
    let mut gathered: Vec<Complex>;
    let points: &mut [Complex] = if radix <= inputs.len() {
        &mut inputs[..radix]
    } else {
        gathered = vec![Complex::ZERO; radix];
        &mut gathered
    };
    for (q, point) in points.iter_mut().enumerate() {
        let x = block[q * span + k];
        *point = if q == 0 { x } else { x * w[q - 1] };
    }
    for r in 0..radix {
        let mut sum = Complex::ZERO;
        for (q, &point) in points.iter().enumerate() {
            sum = sum + point * roots[q * r % radix];
        }
        block[r * span + k] = sum;
    }
}

/// The radices for `n`, fours first so that the passes are few.
fn factor(mut n: usize) -> Vec<usize> {
    let mut radices = Vec::new();
    while n.is_multiple_of(4) {
        radices.push(4);
        n /= 4;
    }
    let mut factor = 2;
    while n > 1 {
        while n.is_multiple_of(factor) {
            radices.push(factor);
            n /= factor;
        }
        factor += 1;
        if factor * factor > n && n > 1 {
            radices.push(n);
            break;
        }
    }
    radices
}

/// A transform of `n` real samples to their `n/2 + 1` frequency bins, and back, through a
/// complex transform of half the size.
#[derive(Debug)]
pub(crate) struct RealFft {
    n: usize,
    half: Fft,
    /// e^(-2πi·k/n) for k in 0..n/2.
    twiddles: Vec<Complex>,
    packed: Vec<Complex>,
    spectrum: Vec<Complex>,
}

impl RealFft {
    /// A plan for `n` samples.
    ///
    /// # Panics
    ///
    /// If `n` is 0 or odd.
    pub(crate) fn new(n: usize) -> Self {
        assert!(
            n > 0 && n.is_multiple_of(2),
            "real transforms of an even size only"
        );
        let m = n / 2;
        RealFft {
            n,
            half: Fft::new(m),
            twiddles: (0..m)
                .map(|k| Complex::twiddle(k as f64 / n as f64))
                .collect(),
            packed: vec![Complex::ZERO; m],
            spectrum: vec![Complex::ZERO; m],
        }
    }

    /// The number of bins: `n/2 + 1`, from 0 Hz to half the sample rate.
    pub(crate) fn bins(&self) -> usize {
        self.n / 2 + 1
    }

    /// X[k] = Σ x[j]·e^(-2πi·jk/n) for k in 0..=n/2, unscaled.
    ///
    /// # Panics
    ///
    /// If `input` is not `n` samples or `output` not [`RealFft::bins`] bins.
    pub(crate) fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        assert_eq!(input.len(), self.n, "input of the wrong size");
        assert_eq!(output.len(), self.bins(), "output of the wrong size");
        let m = self.n / 2;
        for (point, &[even, odd]) in self.packed.iter_mut().zip(input.as_chunks::<2>().0) {
            *point = Complex::new(even, odd);
        }
        self.half.forward(&self.packed, &mut self.spectrum);
        // The even samples' transform and the odd ones', from the one of both packed together.
        let z = &self.spectrum;
        let dc = z[0];
        output[0] = Complex::new(dc.re + dc.im, 0.0);
        output[m] = Complex::new(dc.re - dc.im, 0.0);
        for k in 1..m {
            let (a, b) = (z[k], z[m - k].conj());
            let even = (a + b).scale(0.5);
            let odd = (a - b).scale(0.5).times_minus_i();
            output[k] = even + self.twiddles[k] * odd;
        }
    }

    /// The samples of a spectrum from [`RealFft::forward`], scaled by 1/n so that the two make
    /// a round trip. Bin 0's and bin n/2's imaginary parts are ignored, as a real signal has
    /// none.
    ///
    /// # Panics
    ///
    /// If `input` is not [`RealFft::bins`] bins or `output` not `n` samples.
    pub(crate) fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        assert_eq!(input.len(), self.bins(), "input of the wrong size");
        assert_eq!(output.len(), self.n, "output of the wrong size");
        let m = self.n / 2;
        // The packed transform back from the bins, conjugated so that the forward transform
        // runs it backwards: ifft(x) = conj(fft(conj(x))) / m.
        for k in 0..m {
            let (mut a, mut b) = (input[k], input[m - k].conj());
            if k == 0 {
                a.im = 0.0;
                b.im = 0.0;
            }
            let even = a + b;
            let odd = (a - b) * self.twiddles[k].conj();
            // even + i·odd: the even samples' transform plus i times the odd ones'.
            let packed = even + Complex::new(-odd.im, odd.re);
            self.packed[k] = packed.conj();
        }
        self.half.forward(&self.packed, &mut self.spectrum);
        let scale = 1.0 / self.n as f32;
        for (pair, point) in output.as_chunks_mut::<2>().0.iter_mut().zip(&self.spectrum) {
            pair[0] = point.re * scale;
            pair[1] = -point.im * scale;
        }
    }
}
