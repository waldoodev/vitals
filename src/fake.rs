//! Pretend jobs, for the demo and the tests: programs that print, time out,
//! go quiet or hang the way real ones do. `vitals fake-job <kind>` runs one.

use std::io::Write;
use std::time::Duration;

/// What a pretend job does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Behaviour {
    /// Prints steady progress, now and then a retry.
    Steady,
    /// Prints, but more and more of its calls time out.
    Timeouts,
    /// Prints for a while, then hangs for ever without a word.
    Hang,
    /// Works hard and prints nothing.
    Silent,
    /// Prints a little, then ends with an error.
    Crash,
    /// Rests between rounds, like a watcher.
    Rounds,
}

/// Runs a pretend job until it ends or is stopped. `log`: a file to write
/// to as well (real jobs often log to a file).
pub fn run(behaviour: Behaviour, log: Option<&std::path::Path>, seconds: u64) -> i32 {
    let mut file = log.and_then(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
    });
    let mut say = |text: String| {
        println!("{text}");
        let _ = std::io::stdout().flush();
        if let Some(f) = file.as_mut() {
            let _ = writeln!(f, "{text}");
            let _ = f.flush();
        }
    };
    let start = std::time::Instant::now();
    let mut n: u64 = 0;
    let total = 400;
    loop {
        let elapsed = start.elapsed().as_secs();
        if seconds > 0 && elapsed >= seconds && behaviour != Behaviour::Hang {
            say(format!("done: {n} units"));
            return 0;
        }
        n += 1;
        match behaviour {
            Behaviour::Steady => {
                say(format!(
                    "unit {n}/{total} ok in {:.1}s",
                    0.4 + (n % 7) as f32 * 0.2
                ));
                if n.is_multiple_of(23) {
                    say(format!("unit {n}: HTTP 503, retrying in 2s (attempt 2/5)"));
                }
                std::thread::sleep(Duration::from_millis(350));
            }
            Behaviour::Timeouts => {
                let chance = (elapsed as f32 / 60.0).min(0.8);
                if pseudo(n) < chance {
                    say(format!(
                        "unit {n}: requests.exceptions.ReadTimeout: HTTPSConnectionPool(host='api.example.com', port=443): Read timed out. (read timeout=30)"
                    ));
                    say(format!("unit {n}: retrying (attempt {}/5)", 1 + n % 4));
                } else {
                    say(format!(
                        "unit {n}/{total} ok in {:.1}s",
                        0.6 + (n % 5) as f32 * 0.3
                    ));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Behaviour::Hang => {
                if elapsed < 20 {
                    say(format!("unit {n}/{total} fetched"));
                    std::thread::sleep(Duration::from_millis(400));
                } else {
                    say(format!("unit {n}: waiting for api.example.com ..."));
                    // A read with no timeout: nothing ever comes back.
                    loop {
                        std::thread::sleep(Duration::from_secs(3600));
                    }
                }
            }
            Behaviour::Silent => {
                // Busy without a word.
                let until = std::time::Instant::now() + Duration::from_millis(900);
                let mut x: u64 = n;
                while std::time::Instant::now() < until {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                }
                std::hint::black_box(x);
                std::thread::sleep(Duration::from_millis(100));
            }
            Behaviour::Crash => {
                say(format!("step {n}: loading"));
                std::thread::sleep(Duration::from_millis(600));
                if n >= 12 {
                    say("Traceback (most recent call last):".into());
                    say("  File \"train.py\", line 88, in <module>".into());
                    say("RuntimeError: CUDA out of memory".into());
                    return 1;
                }
            }
            Behaviour::Rounds => {
                say(format!("round {n}: checked 40 items, nothing new"));
                std::thread::sleep(Duration::from_secs(15));
            }
        }
    }
}

/// A repeatable number between 0 and 1.
fn pseudo(n: u64) -> f32 {
    let x = n.wrapping_mul(2654435761) % 1000;
    x as f32 / 1000.0
}
