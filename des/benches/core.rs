//! Criterion benchmarks for the node / message stack.
//!
//! Run:   cargo bench --bench sim_bench
//!        cargo bench --bench sim_bench -- e2e/broadcast      (filter)
//! Save a baseline:  cargo bench -- --save-baseline main
//! Compare later:    cargo bench -- --baseline main
//!
//! Rules every benchmark follows
//!  * setup is excluded from timing (iter_batched, PerIteration for anything with a Sim)
//!  * Sim is reused sequentially (each Sim::new resets the statics), never concurrently
//!  * the scenario is verified ONCE (outside timing) by `verify_*` so a broken
//!    benchmark cannot silently measure an early-exit
//!  * throughput is reported per delivered message copy / per node / per object
//!
//! Everything marked ASSUMED is a guess about API I have not seen; all of them are
//! confined to the `shim` module.

use criterion::{
    BatchSize, BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main,
};
use des::net::medium::{FixedDelay, InstantTransmission};
use des::net::message::{Endpoint, Message};
use des::net::{Channel, Receiver, Tx};
use des::node::Node;
use des::world::World;
use des::{Sim, SimBuilder, object};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Fixture 1: counts what it receives. Shared counter so the harness can read it back.
pub struct Sink {
    pub hits: Arc<AtomicU64>,
}
object!(Sink: Receiver);

impl Receiver for Sink {
    fn receive(&self, _m: Message) {
        self.hits.fetch_add(1, Relaxed);
    }
}

/// Fixture 2: bounces a message back until `hops` is exhausted (ping-pong / chain).
pub struct Bounce {
    pub tx: OnceLock<Tx>,
    pub left: AtomicU64,
    pub hits: Arc<AtomicU64>,
}
object!(Bounce: Receiver);

impl Receiver for Bounce {
    fn receive(&self, m: Message) {
        self.hits.fetch_add(1, Relaxed);
        if self
            .left
            .try_update(Relaxed, Relaxed, |x| x.checked_sub(1))
            .is_ok()
        {
            self.tx
                .get_or_init(|| todo!())
                .send_to(m.src.unwrap(), Message::default().with_kind(1))
                .unwrap();
        }
    }
}

/// Fixture 3: sends one broadcast or unicast when the sim starts.
pub struct Starter {
    pub tx: Tx,
    pub to: Option<Endpoint>, // None => broadcast
    pub count: u64,
}
object!(Starter; {
    fn at_sim_start(&self) {
        for _ in 0..self.count {
            match self.to {
                None => self.tx.send(Message::default()),
                Some(ep) => self.tx.send_to(ep, Message::default()),
            }.unwrap();
        }
    }
});
// impl Starter { fn at_sim_start(&self) { for _ in 0..self.count { ... tx.send / tx.send_to ... } } }

// ───────────────────────────── scenario builders (setup, never timed) ─────────────────────────────

fn medium(sim: &mut SimBuilder, zero_delay: bool) -> Channel {
    // ASSUMED: Channel::new(M) returns the handle `Channel` (type-erased); adjust if it is Arc<Channel>.
    if zero_delay {
        sim.channel("chan", InstantTransmission).erased()
    } else {
        sim.channel("chan", FixedDelay(Duration::from_micros(10)))
            .erased()
    }
}

/// N sinks on one channel, one starter that broadcasts `msgs` times.
/// Returns (sim, counter) – counter must equal `msgs * N` after run().
fn build_broadcast(n: usize, msgs: u64) -> (SimBuilder, Arc<AtomicU64>) {
    let hits = Arc::new(AtomicU64::new(0));

    let mut sim = Sim::new();
    let ch = medium(&mut sim, false);
    for i in 0..n {
        let rx = Sink { hits: hits.clone() };
        let node = sim.simple_node(&format!("n{i}"), rx);
        ch.attach(&node).unwrap();
    }

    let rx = sim.simple_node(
        "sender",
        Sink {
            hits: Arc::default(),
        },
    );
    let tx = ch.attach(&rx).unwrap();

    let st = Starter {
        tx,
        to: None,
        count: msgs,
    };
    sim.simple_node("starter", st);
    (sim, hits)
}

/// Same fan-in, but one unicast per message to the endpoint of the LAST sink
/// (worst case for a linear lookup, plain case for a map).
fn build_unicast(n: usize, msgs: u64) -> (SimBuilder, Arc<AtomicU64>) {
    let hits = Arc::new(AtomicU64::new(0));
    let mut sim = Sim::new();
    let ch = medium(&mut sim, false);
    let mut last = None;
    for i in 0..n {
        let node = sim.simple_node(&format!("n{i}"), Sink { hits: hits.clone() });
        last = Some(ch.attach(&node).unwrap().endpoint()); // ASSUMED: attach -> Result<Tx>
    }

    let rx = sim.simple_node(
        "sender",
        Sink {
            hits: Arc::default(),
        },
    );
    let tx = ch.attach(&rx).unwrap();

    let st = Starter {
        tx,
        to: last,
        count: msgs,
    };
    sim.simple_node("starter", st);
    (sim, hits)
}

/// Two Bounce objects on one channel, `hops` total deliveries. Exercises the
/// per-event path with no fan-out: Medium::delay -> kernel schedule -> dispatch -> hook.
fn build_chain(hops: u64) -> (SimBuilder, Arc<AtomicU64>) {
    let hits = Arc::new(AtomicU64::new(0));
    let mut sim = Sim::new();
    let ch = medium(&mut sim, false);
    let mk = |left| Bounce {
        tx: OnceLock::new(),
        left: AtomicU64::new(left),
        hits: hits.clone(),
    };
    let (a, b) = (
        sim.simple_node("a", mk(hops / 2)),
        sim.simple_node("b", mk(hops / 2)),
    );
    let (ta, tb) = (ch.attach(&a).unwrap(), ch.attach(&b).unwrap());
    let tbe = tb.endpoint();
    let _ = a.tx.set(ta.clone());
    let _ = b.tx.set(tb);
    let st = Starter {
        tx: ta,
        to: Some(tbe),
        count: 1,
    };
    sim.simple_node("starter", st);
    (sim, hits)
}

/// Run and check: panics (outside timing) when the scenario is not what we think it is.
fn run(sim: SimBuilder) {
    let _ = sim.quiet().build().run().assert_no_err(); // ASSUMED: build() consumes; if it borrows, keep `sim` alive
}

#[track_caller]
fn verify(name: &str, mk: impl FnOnce() -> (SimBuilder, Arc<AtomicU64>), expect: u64) {
    let (sim, hits) = mk();
    run(sim);
    assert_eq!(
        hits.load(Relaxed),
        expect,
        "benchmark scenario `{name}` is broken"
    );
}

// ───────────────────────────── group 1: core object model (no Sim) ─────────────────────────────
// Question answered: what do add / lookup / merge / downgrade cost as a node grows?
// Design relevance: the per-node table layout (Vec vs map, index in ObjUID).

trait Probe: Send + Sync {
    fn v(&self) -> u64;
}
struct P0(u64);
struct P1(u64);
object!(P0: Probe);
object!(P1: Probe);

impl Probe for P0 {
    fn v(&self) -> u64 {
        self.0
    }
}
impl Probe for P1 {
    fn v(&self) -> u64 {
        self.0
    }
}

fn node_with(world: &Arc<World>, n: usize) -> Arc<Node> {
    let node = Node::unnamed(&world);
    for i in 0..n {
        if i % 2 == 0 {
            node.add(P0(i as u64));
        } else {
            node.add(P1(i as u64));
        }
    }
    node
}

fn bench_core(c: &mut Criterion) {
    let mut g = c.benchmark_group("core");
    for n in [1usize, 8, 64, 512] {
        g.throughput(Throughput::Elements(n as u64));
        // build a node of n objects (add is O(1) amortized? check the slope)
        g.bench_with_input(BenchmarkId::new("add_n", n), &n, |b, &n| {
            b.iter_batched(
                || (),
                |_| black_box(node_with(&Arc::default(), n)),
                BatchSize::SmallInput,
            )
        });
        // views: all objects exposing dyn Probe (n/2 + n/2)
        let node = node_with(&Arc::default(), n);
        let first = node.get_first_by::<dyn Probe>(|_| true).unwrap(); // ASSUMED: iterator or Vec
        g.bench_with_input(BenchmarkId::new("get_all_dyn", n), &n, |b, _| {
            b.iter(|| black_box(node.get_all::<dyn Probe>().len()))
        });
        // cast from one handle to a sibling view (the hot path of "other object on my node")
        g.bench_with_input(BenchmarkId::new("cast", n), &n, |b, _| {
            b.iter(|| black_box(first.cast::<dyn Probe>().unwrap().v()))
        });
        // ownership-weak handle: documented as O(N) scan
        g.bench_with_input(BenchmarkId::new("downgrade", n), &n, |b, _| {
            b.iter(|| black_box(first.downgrade()))
        });
        // merge of two nodes of n objects each (the global MERGE lock is part of the cost)
        g.bench_with_input(BenchmarkId::new("merge_n+n", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let sim = Sim::new();
                    (node_with(&sim, n), node_with(&*sim, n), sim)
                },
                |(a, bnode, sim)| {
                    a.merge(&bnode);
                    black_box((a, sim))
                },
                BatchSize::SmallInput,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── group 2: executor / kernel overhead ─────────────────────────────
// Question answered: what is the fixed cost of one event, of one node, of one sim?
// Design relevance: a "skip the drain when nothing was spawned or woken" fast path.
// In my prototype the executor entry was ~75% of the per-event cost, so this group is the
// one to compare before/after such a change.

fn bench_overhead(c: &mut Criterion) {
    let mut g = c.benchmark_group("overhead");

    // empty sim: Sim::new + 1 node + build + run, i.e. the floor for every other benchmark.
    g.bench_function("empty_sim", |b| {
        b.iter_batched(
            || {
                let mut s = Sim::new();
                s.simple_node(
                    "a",
                    Sink {
                        hits: Arc::new(AtomicU64::new(0)),
                    },
                );
                s
            },
            |s| run(s),
            BatchSize::PerIteration,
        )
    });

    // per-node cost: N nodes, one object each, no traffic (start hooks only).
    for n in [10usize, 100, 1000] {
        g.throughput(Throughput::Elements(n as u64));
        g.bench_with_input(BenchmarkId::new("idle_nodes", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let mut s = Sim::new();
                    for i in 0..n {
                        s.simple_node(
                            &format!("n{i}"),
                            Sink {
                                hits: Arc::new(AtomicU64::new(0)),
                            },
                        );
                    }
                    s
                },
                |s| run(s),
                BatchSize::PerIteration,
            )
        });
    }

    // events with an already-running node: the pure per-event cost (kernel + dispatch + hook)
    for hops in [100u64, 1000, 10_000] {
        g.throughput(Throughput::Elements(hops));
        g.bench_with_input(BenchmarkId::new("chain_hops", hops), &hops, |b, &h| {
            b.iter_batched(|| build_chain(h).0, |s| run(s), BatchSize::PerIteration)
        });
    }
    g.finish();
}

// ───────────────────────────── group 3: end-to-end message throughput ─────────────────────────────
// Question answered: copies/second for the shapes real models use.
// Throughput is in DELIVERED COPIES, so broadcast/N and unicast/N are directly comparable.

fn bench_e2e(c: &mut Criterion) {
    let mut g = c.benchmark_group("e2e");
    g.sample_size(20); // each iteration is a whole sim

    for n in [10usize, 100, 1000, 4000] {
        // one broadcast to N receivers: cost per copy, includes O(N) endpoint snapshot + N events
        let msgs = 1u64;
        g.throughput(Throughput::Elements(n as u64 * msgs));
        g.bench_with_input(BenchmarkId::new("broadcast", n), &n, |b, &n| {
            b.iter_batched(
                || build_broadcast(n, msgs).0,
                |s| run(s),
                BatchSize::PerIteration,
            )
        });

        // 1000 unicasts to ONE destination in a channel of N endpoints: lookup scaling.
        // (flat across N => lookup is not the problem; slope => it is)
        let uni = 1000u64;
        g.throughput(Throughput::Elements(uni));
        g.bench_with_input(BenchmarkId::new("unicast_to_last", n), &n, |b, &n| {
            b.iter_batched(
                || build_unicast(n, uni).0,
                |s| run(s),
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── group 4: setup cost (build time of a model) ─────────────────────────────
// Question answered: is attaching N endpoints linear? In my prototype it was O(N^2)
// (4.8 us/attach at N=100, 39 us at 1000, 170 us at 4000): copy-on-write list clone per attach.
// Throughput = attaches, so "time per element" should be FLAT if the implementation is linear.

fn bench_setup(c: &mut Criterion) {
    let mut g = c.benchmark_group("setup");
    g.sample_size(20);
    for n in [100usize, 1000, 4000] {
        g.throughput(Throughput::Elements(n as u64));
        g.bench_with_input(BenchmarkId::new("attach", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let mut sim = Sim::new();
                    let ch = sim.channel("chan", InstantTransmission).erased();
                    let objs: Vec<_> = (0..n)
                        .map(|_| {
                            Node::unnamed(&sim.world()).add(Sink {
                                hits: Arc::new(AtomicU64::new(0)),
                            })
                        })
                        .collect();
                    (ch, objs, sim)
                },
                |(ch, objs, sim)| {
                    for o in &objs {
                        black_box(ch.attach(o).unwrap());
                    }
                    (ch, objs, sim)
                },
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── one-time scenario verification ─────────────────────────────

fn bench_all(c: &mut Criterion) {
    verify("broadcast", || build_broadcast(50, 3), 150);
    verify("unicast", || build_unicast(50, 7), 7);
    verify("chain", || build_chain(100), 101);
    bench_core(c);
    bench_overhead(c);
    bench_e2e(c);
    bench_setup(c);
}

criterion_group! {
    name = benches;
    config = Criterion::default().warm_up_time(Duration::from_millis(500)).measurement_time(Duration::from_secs(7));
    targets = bench_all
}
criterion_main!(benches);
