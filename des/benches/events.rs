//! Criterion benchmarks for raw event throughput: kernel queue + node dispatch + closure,
//! with NO message-passing API involved.
//!
//! Run:   cargo bench --bench events
//!        cargo bench --bench events -- chain              (filter)
//!        cargo bench --bench events --features bench_async   (also the async group)
//!
//!
//! Event primitive used everywhere (from your answers):
//!     Ptr<T>::schedule_activation_at(SimTime, impl FnOnce(Ptr<T>))
//! Events are zero-capture closures unless a scenario says otherwise, so the numbers are the
//! queue + dispatch cost and not allocator noise from captured state.
//!
//! Which comparison answers which design question
//!   flood run_only/asc   vs  run_only/shuffled   -> does the queue structure care about insert order?
//!   flood run_only       vs  sched_and_run        -> insert cost vs pop+dispatch cost
//!   flood  capture 0     vs  capture 64 bytes     -> boxing / closure-size cost
//!   chain/width=1        vs  flood                -> steady state (queue depth 1) vs deep queue
//!   chain width sweep                              -> queue-depth scaling
//!   ring/M=1             vs  ring/M=10_000        -> node-switch cost (cache, table lookup)
//!   nodes one_event      vs  two_events           -> cold first dispatch (runtime creation) vs warm
//!   same_time one_node   vs  many_nodes           -> tie-breaking cost and per-node entry
//! A "skip the drain when idle" executor fast path should move: chain, ring, flood, same_time.
//!
//! Everything marked ASSUMED is a guess about the API; all of them live in `shim`.

use criterion::{
    BatchSize, BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main,
};
use des::object;
use des::time::SimTime;
use des::{Sim, SimBuilder, node::Ptr};

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The only object type used. `hits` is shared with the harness so it can verify the run.
pub struct Cell {
    pub hits: Arc<AtomicU64>,
    pub order: Mutex<Vec<u64>>, // only touched by the order check, never in timed code
}
object!(Cell);

/// ASSUMED: SimTime is constructible from a Duration. Adjust (SimTime::from_nanos, SimTime(ns), ...).
pub fn st(ns: u64) -> SimTime {
    SimTime::from_duration(Duration::from_nanos(ns))
}

/// One node with one Cell. ASSUMED: xnode_simple returns something with `.obj() -> Ptr<Cell>`.
pub fn add_cell(sim: &mut SimBuilder, name: &str, hits: &Arc<AtomicU64>) -> Ptr<Cell> {
    sim.simple_node(
        name,
        Cell {
            hits: hits.clone(),
            order: Mutex::new(Vec::new()),
        },
    )
}

/// ASSUMED: scheduling works before run() (events are queued on the kernel of the current Sim).
/// If it only works inside a running sim, schedule the first event from an at_sim_start hook
/// instead and keep everything else the same.
pub fn run(sim: SimBuilder) {
    let _ = sim.quiet().build().run().assert_no_err(); // ASSUMED: build() consumes
}

pub async fn sleep(duration: Duration) {
    des::time::sleep(duration).await;
}

/// ASSUMED: spawn a 'static future on the node of `p`, at sim time 0.
pub fn spawn_at_start(
    p: &Ptr<Cell>,
    f: impl std::future::Future<Output = ()> + Send + Sync + 'static,
) {
    p.schedule_activation_at(
        |p| {
            let _ = p.node().spawn(f);
        },
        SimTime::ZERO,
    );
}

// ───────────────────────────── worlds & helpers (setup, never timed) ─────────────────────────────

struct World {
    sim: SimBuilder,
    hits: Arc<AtomicU64>,
    cells: Vec<Ptr<Cell>>,
}

fn world(nodes: usize) -> World {
    let hits = Arc::new(AtomicU64::new(0));
    let mut sim = Sim::new(());
    let cells = (0..nodes)
        .map(|i| add_cell(&mut sim, &format!("n{i}"), &hits))
        .collect();
    World { sim, hits, cells }
}

#[derive(Clone, Copy)]
enum Order {
    Asc,
    Shuffled,
}

impl Order {
    fn name(self) -> &'static str {
        match self {
            Order::Asc => "asc",
            Order::Shuffled => "shuffled",
        }
    }
}

/// Distinct timestamps 1..=n, ascending or in a fixed pseudo-random permutation (xorshift, no deps).
fn times(n: usize, order: Order) -> Vec<u64> {
    let mut v: Vec<u64> = (1..=n as u64).collect();
    if let Order::Shuffled = order {
        let mut s = 0x9E3779B97F4A7C15u64;
        for i in (1..v.len()).rev() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            v.swap(i, (s % (i as u64 + 1)) as usize);
        }
    }
    v
}

fn flood(c: &Ptr<Cell>, ts: &[u64]) {
    for &t in ts {
        c.schedule_activation_at(
            |p| {
                p.hits.fetch_add(1, Relaxed);
            },
            st(t),
        );
    }
}

/// Same, but every closure captures 64 bytes (forces a bigger box).
fn flood_capture64(c: &Ptr<Cell>, ts: &[u64]) {
    for &t in ts {
        let pad = [t; 8];
        c.schedule_activation_at(
            move |p| {
                black_box(&pad);
                p.hits.fetch_add(1, Relaxed);
            },
            st(t),
        );
    }
}

/// Self-rescheduling chain: each event schedules the next one `stride` later.
fn chain_step(p: Ptr<Cell>, t: u64, stride: u64, left: u64) {
    p.hits.fetch_add(1, Relaxed);
    if left > 1 {
        p.schedule_activation_at(
            move |p| chain_step(p, t + stride, stride, left - 1),
            st(t + stride),
        );
    }
}

/// Token passed around `ring`: every hop is an activation of ANOTHER node.
/// (One Arc clone per hop is part of the measured cost; models hold peer pointers too.)
fn ring_step(p: Ptr<Cell>, ring: Arc<Vec<Ptr<Cell>>>, i: usize, t: u64, left: u64) {
    p.hits.fetch_add(1, Relaxed);
    if left > 1 {
        let j = (i + 1) % ring.len();
        let r2 = ring.clone();
        ring[j].schedule_activation_at(move |p| ring_step(p, r2, j, t + 1, left - 1), st(t + 1));
    }
}

// ───────────────────────────── group 1: flood (pre-scheduled events, one node) ─────────────────────────────

fn bench_flood(c: &mut Criterion) {
    let mut g = c.benchmark_group("flood");
    g.sample_size(20);
    for n in [100, 1_000usize, 10_000] {
        g.throughput(Throughput::Elements(n as u64));
        for order in [Order::Asc, Order::Shuffled] {
            // scheduling excluded: pure pop + dispatch + closure
            g.bench_with_input(
                BenchmarkId::new(format!("run_only/{}", order.name()), n),
                &n,
                |b, &n| {
                    b.iter_batched(
                        || {
                            let w = world(1);
                            flood(&w.cells[0], &times(n, order));
                            w.sim
                        },
                        run,
                        BatchSize::PerIteration,
                    )
                },
            );
            // scheduling included: insert + pop + dispatch
            g.bench_with_input(
                BenchmarkId::new(format!("sched_and_run/{}", order.name()), n),
                &n,
                |b, &n| {
                    b.iter_batched(
                        || (world(1), times(n, order)),
                        |(w, ts)| {
                            flood(&w.cells[0], &ts);
                            run(w.sim)
                        },
                        BatchSize::PerIteration,
                    )
                },
            );
        }
    }
    // closure size effect, one size only
    let n = 10_000usize;
    g.throughput(Throughput::Elements(n as u64));
    g.bench_function("sched_and_run/asc/capture64/10000", |b| {
        b.iter_batched(
            || (world(1), times(n, Order::Asc)),
            |(w, ts)| {
                flood_capture64(&w.cells[0], &ts);
                run(w.sim)
            },
            BatchSize::PerIteration,
        )
    });
    g.finish();
}

// ───────────────────────────── group 2: chain (steady state, queue depth = width) ─────────────────────────────

const CHAIN_TOTAL: u64 = 100_000;

fn bench_chain(c: &mut Criterion) {
    let mut g = c.benchmark_group("chain");
    g.sample_size(20);
    g.throughput(Throughput::Elements(CHAIN_TOTAL));
    for width in [1u64, 16, 256, 4096] {
        g.bench_with_input(BenchmarkId::new("width", width), &width, |b, &w| {
            b.iter_batched(
                || {
                    let world = world(1);
                    for k in 0..w {
                        // stride = w keeps the w chains interleaved at distinct times
                        world.cells[0].schedule_activation_at(
                            move |p| chain_step(p, k, w, CHAIN_TOTAL / w),
                            st(k),
                        );
                    }
                    world.sim
                },
                run,
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── group 3: ring (node-switch cost, fixed total events) ─────────────────────────────

fn bench_ring(c: &mut Criterion) {
    let mut g = c.benchmark_group("ring");
    g.sample_size(20);
    g.throughput(Throughput::Elements(CHAIN_TOTAL));
    for m in [1usize, 100, 10_000] {
        g.bench_with_input(BenchmarkId::new("nodes", m), &m, |b, &m| {
            b.iter_batched(
                || {
                    let w = world(m);
                    let ring = Arc::new(w.cells.clone());
                    let r0 = ring.clone();
                    ring[0].schedule_activation_at(
                        move |p| ring_step(p, r0, 0, 1, CHAIN_TOTAL),
                        st(1),
                    );
                    (w.sim, ring) // keep ring alive until after the run
                },
                |(sim, ring)| {
                    run(sim);
                    drop(black_box(ring));
                },
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── group 4: nodes (cold vs warm first dispatch) ─────────────────────────────

fn bench_nodes(c: &mut Criterion) {
    let mut g = c.benchmark_group("nodes");
    g.sample_size(10);
    for m in [10usize, 100, 1_000, 10_000] {
        for per_node in [1u64, 2] {
            g.throughput(Throughput::Elements(m as u64 * per_node));
            let name = if per_node == 1 {
                "one_event"
            } else {
                "two_events"
            };
            g.bench_with_input(BenchmarkId::new(name, m), &m, |b, &m| {
                b.iter_batched(
                    || {
                        let w = world(m);
                        for (i, cell) in w.cells.iter().enumerate() {
                            for k in 0..per_node {
                                cell.schedule_activation_at(
                                    |p| {
                                        p.hits.fetch_add(1, Relaxed);
                                    },
                                    st(1 + i as u64 * 2 + k),
                                );
                            }
                        }
                        w.sim
                    },
                    run,
                    BatchSize::PerIteration,
                )
            });
        }
    }
    g.finish();
}

// ───────────────────────────── group 5: same-time batch (tie-breaking) ─────────────────────────────

fn bench_same_time(c: &mut Criterion) {
    let mut g = c.benchmark_group("same_time");
    g.sample_size(10);
    for n in [1_000usize, 10_000] {
        g.throughput(Throughput::Elements(n as u64));
        g.bench_with_input(BenchmarkId::new("one_node", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let w = world(1);
                    for _ in 0..n {
                        w.cells[0].schedule_activation_at(
                            |p| {
                                p.hits.fetch_add(1, Relaxed);
                            },
                            st(1000),
                        );
                    }
                    w.sim
                },
                run,
                BatchSize::PerIteration,
            )
        });
        g.bench_with_input(BenchmarkId::new("many_nodes", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let w = world(n);
                    for cell in &w.cells {
                        cell.schedule_activation_at(
                            |p| {
                                p.hits.fetch_add(1, Relaxed);
                            },
                            st(1000),
                        );
                    }
                    w.sim
                },
                run,
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── group 6: async (feature-gated) ─────────────────────────────

fn bench_async(c: &mut Criterion) {
    const K: u64 = 100;
    let mut g = c.benchmark_group("async");
    g.sample_size(10);
    for w in [1u64, 64, 1024] {
        // W tasks, each sleeping K times on sim time: timer wakeups through the executor
        g.throughput(Throughput::Elements(w * K));
        g.bench_with_input(BenchmarkId::new("sleep_loop", w), &w, |b, &w| {
            b.iter_batched(
                || {
                    let wd = world(1);
                    for _ in 0..w {
                        let hits = wd.hits.clone();
                        spawn_at_start(&wd.cells[0], async move {
                            for _ in 0..K {
                                sleep(Duration::from_micros(1)).await;
                                hits.fetch_add(1, Relaxed);
                            }
                        });
                    }
                    wd.sim
                },
                run,
                BatchSize::PerIteration,
            )
        });
        // W tasks that finish immediately: pure spawn + first poll
        g.throughput(Throughput::Elements(w));
        g.bench_with_input(BenchmarkId::new("spawn_only", w), &w, |b, &w| {
            b.iter_batched(
                || {
                    let wd = world(1);
                    for _ in 0..w {
                        let hits = wd.hits.clone();
                        spawn_at_start(&wd.cells[0], async move {
                            hits.fetch_add(1, Relaxed);
                        });
                    }
                    wd.sim
                },
                run,
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

// ───────────────────────────── one-time scenario verification (outside timing) ─────────────────────────────

fn verify() {
    println!("verify");

    // flood, both orders
    for order in [Order::Asc, Order::Shuffled] {
        let w = world(1);
        flood(&w.cells[0], &times(500, order));
        let h = w.hits.clone();
        run(w.sim);
        assert_eq!(h.load(Relaxed), 500, "flood/{} is broken", order.name());
    }

    // chain, widths
    for width in [1u64, 16] {
        let total = 1600u64;
        let w = world(1);
        for k in 0..width {
            w.cells[0]
                .schedule_activation_at(move |p| chain_step(p, k, width, total / width), st(k));
        }
        let h = w.hits.clone();
        run(w.sim);
        assert_eq!(h.load(Relaxed), total, "chain width={width} is broken");
    }
    // ring
    for m in [1usize, 7] {
        let w = world(m);
        let ring = Arc::new(w.cells.clone());
        let r0 = ring.clone();
        ring[0].schedule_activation_at(move |p| ring_step(p, r0, 0, 1, 700), st(1));
        let h = w.hits.clone();
        run(w.sim);
        assert_eq!(h.load(Relaxed), 700, "ring nodes={m} is broken");
    }
    // nodes + same_time
    let w = world(50);
    for cell in &w.cells {
        cell.schedule_activation_at(
            |p| {
                p.hits.fetch_add(1, Relaxed);
            },
            st(1000),
        );
    }
    let h = w.hits.clone();
    run(w.sim);
    assert_eq!(h.load(Relaxed), 50, "same_time/many_nodes is broken");

    // Ordering of same-time events on one node: informational only (prints, never fails).
    let w = world(1);
    for i in 0..100u64 {
        w.cells[0].schedule_activation_at(move |p| p.order.lock().unwrap().push(i), st(5));
    }
    let cell = w.cells[0].clone();
    run(w.sim);
    let o = cell.order.lock().unwrap().clone();
    let fifo = o.windows(2).all(|x| x[0] < x[1]);
    eprintln!("[events bench] same-time events run in schedule order (FIFO): {fifo}");
}

fn bench_all(c: &mut Criterion) {
    verify();
    bench_flood(c);
    bench_chain(c);
    bench_ring(c);
    bench_nodes(c);
    bench_same_time(c);
    bench_async(c);
}

criterion_group! {
    name = benches;
    config = Criterion::default().warm_up_time(Duration::from_millis(500)).measurement_time(Duration::from_secs(3));
    targets = bench_all
}
criterion_main!(benches);
