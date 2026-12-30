//! Profiling binary: the message-passing path (Channel, Medium, Tx, Receiver).
//!
//! Cargo.toml:
//!   [[bin]]  name = "profile_msg"  path = "profile/profile_msg.rs"
//!   [profile.profiling]  inherits = "release"  debug = true
//!
//! Build and profile:
//!   RUSTFLAGS="-C force-frame-pointers=yes" cargo build --profile profiling --bin profile_msg
//!   perf record -F 999 -g -- target/profiling/profile_msg --scenario broadcast --size 1000 --seconds 10
//!   perf report --no-children                          # or: samply record ... / cargo flamegraph ...
//!
//! What each scenario isolates:
//!   broadcast  --size receivers, --total broadcasts: the fan-out copy path (snapshot, Pending, schedule, arrive, receive)
//!   unicast    --size endpoints, --total sends to the LAST one: destination lookup + one copy per send
//!   pingpong   two endpoints, --total bounces: per-message latency path with no fan-out
//!   attach     --size endpoints attached to one channel: setup cost (expected O(N^2) before the in-place fix)
//! The attach scenario measures setup itself, so its "setup" line is the sim construction only.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use des::{
    Sim, SimBuilder,
    net::{
        Channel, Receiver, Tx,
        medium::FixedDelay,
        message::{Endpoint, Message},
    },
    node::{Object, Ptr},
    object,
    time::SimTime,
};

pub struct Args {
    pub scenario: String,
    pub size: Option<usize>,
    pub total: Option<u64>,
    pub seconds: f64,
    pub reps: Option<u64>,
}
impl Args {
    pub fn size_or(&self, d: usize) -> usize {
        self.size.unwrap_or(d)
    }
    pub fn total_or(&self, d: u64) -> u64 {
        self.total.unwrap_or(d)
    }
}

/// `--scenario <name> [--size N] [--total N] [--seconds S | --reps R]`
pub fn parse(bin: &str, scenarios: &[(&str, &str)]) -> Args {
    let usage = || {
        eprintln!(
            "usage: {bin} --scenario <name> [--size N] [--total N] [--seconds S | --reps R]\n"
        );
        eprintln!("  --size     the scenario's width (nodes, endpoints, chains ...)");
        eprintln!("  --total    the scenario's amount of work per repetition (events, sends ...)");
        eprintln!("  --seconds  keep repeating fresh simulations for this long (default 10)");
        eprintln!("  --reps     instead: exactly this many repetitions\n\nscenarios:");
        for (n, d) in scenarios {
            eprintln!("  {n:<12} {d}");
        }
    };
    let mut a = Args {
        scenario: String::new(),
        size: None,
        total: None,
        seconds: 10.0,
        reps: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = |what: &str| {
            it.next().unwrap_or_else(|| {
                eprintln!("{flag} needs {what}");
                usage();
                std::process::exit(2)
            })
        };
        let bad = |v: &str| -> ! {
            eprintln!("bad value for {flag}: {v}");
            std::process::exit(2)
        };
        match flag.as_str() {
            "--scenario" => a.scenario = val("a name"),
            "--size" => {
                let v = val("a number");
                a.size = Some(v.parse().unwrap_or_else(|_| bad(&v)))
            }
            "--total" => {
                let v = val("a number");
                a.total = Some(v.parse().unwrap_or_else(|_| bad(&v)))
            }
            "--seconds" => {
                let v = val("a number");
                a.seconds = v.parse().unwrap_or_else(|_| bad(&v))
            }
            "--reps" => {
                let v = val("a number");
                a.reps = Some(v.parse().unwrap_or_else(|_| bad(&v)))
            }
            "--help" | "-h" => {
                usage();
                std::process::exit(0)
            }
            other => {
                eprintln!("unknown argument {other}");
                usage();
                std::process::exit(2)
            }
        }
    }
    if !scenarios.iter().any(|(n, _)| *n == a.scenario) {
        eprintln!("unknown or missing scenario {:?}", a.scenario);
        usage();
        std::process::exit(2);
    }
    a
}

pub fn st(ns: u64) -> SimTime {
    SimTime::from_duration(Duration::from_nanos(ns))
}

pub fn add<T: Object>(sim: &mut SimBuilder, name: &str, obj: T) -> Ptr<T> {
    sim.simple_node(name, obj)
}

pub fn channel(sim: &mut SimBuilder) -> Channel<FixedDelay> {
    sim.channel("chan", FixedDelay(Duration::from_micros(10)))
}

pub fn attach<T: Receiver + Send + Sync + 'static>(ch: &Channel<FixedDelay>, p: &Ptr<T>) -> Tx {
    ch.attach(p).expect("attach").erased()
}

pub fn run_sim(sim: SimBuilder) {
    let _ = sim.build().run().assert_no_err();
}

pub struct Starter {
    pub tx: Mutex<Option<Tx>>,
    pub to: Mutex<Option<Endpoint>>, // None: broadcast
    pub count: u64,
}
object!(Starter: Receiver);
impl Receiver for Starter {
    fn receive(&self, _m: Message) {}
}
impl Starter {
    pub fn fire(&self) {
        let tx = self.tx.lock().unwrap();
        let tx = tx.as_ref().unwrap();
        let to = *self.to.lock().unwrap();
        for _ in 0..self.count {
            match to {
                Some(d) => tx.send_to(d, Message::default().with_kind(1)).unwrap(),
                None => tx.send(Message::default().with_kind(1)).unwrap(),
            };
        }
    }
}

pub struct Sink {
    pub hits: Arc<AtomicU64>,
}
object!(Sink: Receiver);
impl Receiver for Sink {
    fn receive(&self, _m: Message) {
        self.hits.fetch_add(1, Relaxed);
    }
}

pub struct Cell {
    pub hits: Arc<AtomicU64>,
}
object!(Cell);

pub struct Job {
    pub run: Box<dyn FnOnce() -> u64>,
    pub expect: u64,
}

/// Build a fresh job, run it, check it, repeat until `--seconds` or `--reps`. Setup is timed
/// separately so you can tell how much of a profile is setup.
pub fn drive(a: &Args, mut build: impl FnMut() -> Job) {
    let (mut setup, mut run, mut events, mut reps) = (Duration::ZERO, Duration::ZERO, 0u64, 0u64);
    let started = Instant::now();
    loop {
        let t = Instant::now();
        let job = build();
        setup += t.elapsed();
        let t = Instant::now();
        let got = (job.run)();
        run += t.elapsed();
        assert_eq!(
            got, job.expect,
            "scenario `{}` is broken: it observed {got} events, expected {}",
            a.scenario, job.expect
        );
        events += got;
        reps += 1;
        let done = match a.reps {
            Some(r) => reps >= r,
            None => started.elapsed().as_secs_f64() >= a.seconds,
        };
        if done {
            break;
        }
    }
    let wall = setup + run;
    println!("scenario={} reps={reps} events={events}", a.scenario);
    println!(
        "run   {:>9.3} s   {:>8.1} ns/event   {:>7.2} M events/s",
        run.as_secs_f64(),
        run.as_nanos() as f64 / events as f64,
        events as f64 / run.as_secs_f64() / 1e6
    );
    println!(
        "setup {:>9.3} s   {:>5.1}% of the process time spent in this loop (a profile includes it; raise --total to shrink it)",
        setup.as_secs_f64(),
        100.0 * setup.as_secs_f64() / wall.as_secs_f64()
    );
}

/// n sinks and one starter, all attached to one channel. Returns the starter's pointer.
fn fan(n: usize, count: u64, to_last: bool) -> (SimBuilder, Arc<AtomicU64>, Ptr<Starter>) {
    let hits = Arc::new(AtomicU64::new(0));
    let mut sim = Sim::new();
    let ch = channel(&mut sim);
    let mut last = None;
    for i in 0..n {
        let p = add(&mut sim, &format!("n{i}"), Sink { hits: hits.clone() });
        last = Some(attach(&ch, &p).endpoint());
    }
    let st_ptr = add(
        &mut sim,
        "starter",
        Starter {
            tx: Mutex::new(None),
            to: Mutex::new(to_last.then_some(last).flatten()),
            count,
        },
    );
    *st_ptr.tx.lock().unwrap() = Some(attach(&ch, &st_ptr));
    (sim, hits, st_ptr)
}

fn go(sim: SimBuilder, hits: Arc<AtomicU64>, starter: Ptr<Starter>, expect: u64) -> Job {
    starter.schedule_activation_at(|p| p.fire(), st(1));
    Job {
        run: Box::new(move || {
            run_sim(sim);
            drop(starter);
            hits.load(Relaxed)
        }),
        expect,
    }
}

fn main() {
    let a = parse(
        "profile_msg",
        &[
            (
                "broadcast",
                "--size receivers (1000), --total broadcasts (200)",
            ),
            (
                "unicast",
                "--size endpoints (1000), --total sends to the last one (1000000)",
            ),
            ("pingpong", "two endpoints, --total bounces (1000000)"),
            ("attach", "--size endpoints attached to one channel (4000)"),
        ],
    );
    match a.scenario.as_str() {
        "broadcast" => {
            let (n, msgs) = (a.size_or(1000), a.total_or(200));
            drive(&a, || {
                let (sim, hits, s) = fan(n, msgs, false);
                go(sim, hits, s, n as u64 * msgs)
            });
        }
        "unicast" => {
            let (n, sends) = (a.size_or(1000), a.total_or(1_000_000));
            drive(&a, || {
                let (sim, hits, s) = fan(n, sends, true);
                go(sim, hits, s, sends)
            });
        }
        "pingpong" => {
            let bounces = a.total_or(1_000_000) / 2 * 2;
            drive(&a, || {
                let hits = Arc::new(AtomicU64::new(0));

                let mut sim = Sim::new();
                let ch = channel(&mut sim);
                let mk = |h: &Arc<AtomicU64>| Bounce {
                    tx: Mutex::new(None),
                    left: AtomicU64::new(bounces / 2),
                    hits: h.clone(),
                };
                let (pa, pb) = (add(&mut sim, "a", mk(&hits)), add(&mut sim, "b", mk(&hits)));
                let (ta, tb) = (attach(&ch, &pa), attach(&ch, &pb));
                let to_b = tb.endpoint();
                // the starter sends AS `a` (it shares a's Tx), so b's first bounce goes back to a
                let s = add(
                    &mut sim,
                    "starter",
                    Starter {
                        tx: Mutex::new(Some(ta.clone())),
                        to: Mutex::new(Some(to_b)),
                        count: 1,
                    },
                );
                *pa.tx.lock().unwrap() = Some(ta);
                *pb.tx.lock().unwrap() = Some(tb);
                // the starter's first message is a delivery too: bounces + 1
                go(sim, hits, s, bounces + 1)
            });
        }
        "attach" => {
            let n = a.size_or(4000);
            drive(&a, || {
                let hits = Arc::new(AtomicU64::new(0));
                let mut sim = Sim::new();
                let ch = channel(&mut sim);
                let ptrs: Vec<_> = (0..n)
                    .map(|i| add(&mut sim, &format!("n{i}"), Sink { hits: hits.clone() }))
                    .collect();
                Job {
                    run: Box::new(move || {
                        let mut ok = 0;
                        for p in &ptrs {
                            std::hint::black_box(attach(&ch, p));
                            ok += 1;
                        }
                        drop((sim, ptrs));
                        ok
                    }),
                    expect: n as u64,
                }
            });
        }
        _ => unreachable!("parse() checked the name"),
    }
}

pub struct Bounce {
    pub tx: Mutex<Option<Tx>>,
    pub left: AtomicU64,
    pub hits: Arc<AtomicU64>,
}

object!(Bounce:  Receiver);
impl Receiver for Bounce {
    fn receive(&self, m: Message) {
        self.hits.fetch_add(1, Relaxed);
        if self
            .left
            .try_update(Relaxed, Relaxed, |x| x.checked_sub(1))
            .is_ok()
        {
            let tx = self.tx.lock().unwrap();
            tx.as_ref()
                .unwrap()
                .send_to(m.src.unwrap(), Message::default().with_kind(1))
                .unwrap();
        }
    }
}
