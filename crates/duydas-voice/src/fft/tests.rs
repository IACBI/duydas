use super::*;
use crate::testing::Rng;

/// Sizes with every butterfly, repeated factors, two large primes, and the ones voice uses.
const SIZES: [usize; 22] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 25, 30, 49, 60, 64, 77, 97, 480, 960, 1024,
];

fn noise(rng: &mut Rng, n: usize) -> Vec<Complex> {
    (0..n)
        .map(|_| Complex::new(rng.unit() as f32 * 2.0 - 1.0, rng.unit() as f32 * 2.0 - 1.0))
        .collect()
}

/// The transform by its definition, in f64.
fn dft(input: &[Complex]) -> Vec<(f64, f64)> {
    let n = input.len();
    (0..n)
        .map(|k| {
            input
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (j, x)| {
                    let angle = -TAU * ((j * k) % n) as f64 / n as f64;
                    let (c, s) = (angle.cos(), angle.sin());
                    let (xr, xi) = (f64::from(x.re), f64::from(x.im));
                    (re + xr * c - xi * s, im + xr * s + xi * c)
                })
        })
        .collect()
}

/// The largest difference, relative to the largest magnitude.
fn error(got: &[Complex], want: &[(f64, f64)]) -> f64 {
    let scale = want
        .iter()
        .map(|(re, im)| re.hypot(*im))
        .fold(1e-9, f64::max);
    got.iter()
        .zip(want)
        .map(|(g, (re, im))| (f64::from(g.re) - re).hypot(f64::from(g.im) - im))
        .fold(0.0, f64::max)
        / scale
}

#[test]
fn the_transform_is_the_dft() {
    let mut rng = Rng(7);
    for n in SIZES {
        let fft = Fft::new(n);
        let input = noise(&mut rng, n);
        let mut output = vec![Complex::ZERO; n];
        fft.forward(&input, &mut output);
        let error = error(&output, &dft(&input));
        assert!(error < 2e-6, "{n} points: error {error:e}");
    }
}

#[test]
fn every_size_up_to_256_and_some_beyond() {
    // Beyond: two primes over 5, and a prime over 64, whose butterfly allocates.
    let sizes = (1..=256).chain([143, 262, 524]);
    let mut rng = Rng(19);
    for n in sizes {
        let fft = Fft::new(n);
        let input = noise(&mut rng, n);
        let mut output = vec![Complex::ZERO; n];
        fft.forward(&input, &mut output);
        let off = error(&output, &dft(&input));
        assert!(off < 2e-6, "{n} points: error {off:e}");
        if n % 2 == 0 {
            let mut real = RealFft::new(n);
            let samples: Vec<f32> = input.iter().map(|x| x.re).collect();
            let mut spectrum = vec![Complex::ZERO; real.bins()];
            real.forward(&samples, &mut spectrum);
            let complex: Vec<_> = samples.iter().map(|&x| Complex::new(x, 0.0)).collect();
            let off = error(&spectrum, &dft(&complex)[..n / 2 + 1]);
            assert!(off < 2e-6, "{n} real samples: error {off:e}");
        }
    }
}

#[test]
fn the_inverse_is_the_inverse_dft() {
    // On spectra no forward transform made: the samples whose spectrum matches them in every
    // bin but the imaginary parts of the first and last, which a real signal cannot have.
    let mut rng = Rng(23);
    for n in [2, 4, 6, 8, 10, 14, 30, 262, 960] {
        let mut real = RealFft::new(n);
        let spectrum = noise(&mut rng, real.bins());
        let mut output = vec![0.0; n];
        real.inverse(&spectrum, &mut output);
        // x[j] = (X[0] + (-1)^j X[n/2] + 2 Σ Re(X[k] e^(2πi·jk/n))) / n, with X[0] and X[n/2]
        // taken as real.
        let m = n / 2;
        for (j, &got) in output.iter().enumerate() {
            let sign = if j % 2 == 0 { 1.0 } else { -1.0 };
            let mut want = f64::from(spectrum[0].re) + sign * f64::from(spectrum[m].re);
            for (k, x) in spectrum.iter().enumerate().take(m).skip(1) {
                let angle = TAU * ((j * k) % n) as f64 / n as f64;
                want += 2.0 * (f64::from(x.re) * angle.cos() - f64::from(x.im) * angle.sin());
            }
            want /= n as f64;
            assert!(
                (f64::from(got) - want).abs() < 2e-6,
                "{n} samples, sample {j}: {got} against {want}"
            );
        }
    }
}

#[test]
#[should_panic(expected = "no points")]
fn no_points_is_refused() {
    Fft::new(0);
}

#[test]
#[should_panic(expected = "even size")]
fn an_odd_real_size_is_refused() {
    RealFft::new(7);
}

#[test]
#[should_panic(expected = "wrong size")]
fn the_wrong_length_is_refused() {
    let mut real = RealFft::new(8);
    real.forward(&[0.0; 6], &mut [Complex::ZERO; 5]);
}

#[test]
fn radices_are_factored_small_and_whole() {
    assert_eq!(factor(960), [4, 4, 4, 3, 5]);
    assert_eq!(factor(480), [4, 4, 2, 3, 5]);
    assert_eq!(factor(1024), [4, 4, 4, 4, 4]);
    assert_eq!(factor(77), [7, 11]);
    assert_eq!(factor(97), [97]);
    assert_eq!(factor(1), [0usize; 0]);
    for n in 1..2000 {
        assert_eq!(factor(n).iter().product::<usize>(), n, "{n}");
    }
}

#[test]
fn an_impulse_has_every_frequency_and_a_tone_one() {
    let n = 960;
    let fft = Fft::new(n);
    let mut impulse = vec![Complex::ZERO; n];
    impulse[0] = Complex::new(1.0, 0.0);
    let mut output = vec![Complex::ZERO; n];
    fft.forward(&impulse, &mut output);
    assert!(
        output
            .iter()
            .all(|x| (x.re - 1.0).abs() < 1e-6 && x.im.abs() < 1e-6)
    );

    // e^(2πi·50j/n) lands in bin 50 alone, with all of its energy.
    let tone: Vec<_> = (0..n)
        .map(|j| Complex::twiddle(-((50 * j) as f64) / n as f64))
        .collect();
    fft.forward(&tone, &mut output);
    for (k, x) in output.iter().enumerate() {
        let want = if k == 50 { n as f32 } else { 0.0 };
        assert!(
            (x.re - want).abs() < 1e-3 && x.im.abs() < 1e-3,
            "bin {k}: {x:?}"
        );
    }
}

#[test]
fn real_transforms_match_the_complex_one_and_go_back() {
    let mut rng = Rng(11);
    for n in [2, 4, 6, 10, 22, 30, 98, 480, 960, 1024] {
        let mut real = RealFft::new(n);
        assert_eq!(real.bins(), n / 2 + 1);
        let samples: Vec<f32> = noise(&mut rng, n).iter().map(|x| x.re).collect();
        let mut spectrum = vec![Complex::ZERO; real.bins()];
        real.forward(&samples, &mut spectrum);
        let complex: Vec<_> = samples.iter().map(|&x| Complex::new(x, 0.0)).collect();
        let want = dft(&complex);
        let error = error(&spectrum, &want[..n / 2 + 1]);
        assert!(error < 2e-6, "{n} samples: error {error:e}");
        assert_eq!(spectrum[0].im, 0.0);
        assert_eq!(spectrum[n / 2].im, 0.0);

        let mut back = vec![0.0; n];
        real.inverse(&spectrum, &mut back);
        let worst = samples
            .iter()
            .zip(&back)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        // Measured up to 9·10⁻⁷ among even sizes to 400.
        assert!(worst < 2e-6, "{n} samples: round trip off by {worst:e}");
    }
}

#[test]
fn the_inverse_ignores_what_a_real_signal_cannot_have() {
    let n = 960;
    let mut real = RealFft::new(n);
    let mut rng = Rng(13);
    let samples: Vec<f32> = noise(&mut rng, n).iter().map(|x| x.re).collect();
    let mut spectrum = vec![Complex::ZERO; real.bins()];
    real.forward(&samples, &mut spectrum);
    let mut clean = vec![0.0; n];
    real.inverse(&spectrum, &mut clean);
    spectrum[0].im = 5.0;
    spectrum[n / 2].im = -3.0;
    let mut stray = vec![0.0; n];
    real.inverse(&spectrum, &mut stray);
    assert_eq!(clean, stray);
}

#[test]
fn energy_is_kept() {
    // Parseval: Σ|x|² = Σ|X|²/n, over the full spectrum; the real one counts each bin but the
    // first and last twice.
    let n = 960;
    let mut real = RealFft::new(n);
    let mut rng = Rng(17);
    let samples: Vec<f32> = noise(&mut rng, n).iter().map(|x| x.re).collect();
    let mut spectrum = vec![Complex::ZERO; real.bins()];
    real.forward(&samples, &mut spectrum);
    let time: f32 = samples.iter().map(|x| x * x).sum();
    let frequency: f32 = spectrum
        .iter()
        .enumerate()
        .map(|(k, x)| {
            if k == 0 || k == n / 2 {
                x.norm()
            } else {
                2.0 * x.norm()
            }
        })
        .sum::<f32>()
        / n as f32;
    assert!(
        (time - frequency).abs() / time < 1e-5,
        "{time} against {frequency}"
    );
}
