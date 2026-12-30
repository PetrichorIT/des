//! Conservative-window scheduler: `Arc<World>` is the global state, `Arc<WorldView>` the thread-local view.
//!
//! ```text
//!  World (shared, Send + Sync)               WorldView (one per worker thread, !Send: Cells)
//!  ───────────────────────────               ───────────────────────────────────────────────
//!  nodes: frozen slots (seq, rng, handler)   now, current node, window end   <- "now" is per view (LP-local)
//!  cq: the global event queue                local heap of the group being run (follow-ups inside the window)
//!  plan: this window's groups                outbox: events for after the window, merged by the leader
//!  slots: per-worker outbox hand-over        TLS: with_view(|v| ..), now(), send(), after(), rand()
//!  barrier, abort flag, stats
//! ```
//!
//! One window = `[T, T + lookahead)` where `T` is the earliest queued event.
//!   leader (worker 0, serial): merge the outboxes in canonical order, pop the window's events, group by node
//!   B1  ---------------------------------------------------------------------------------------------------
//!   all workers: claim groups (one node's events, in order) and run them; sends go to the outbox
//!   B2  ---------------------------------------------------------------------------------------------------
//!
//! Why this is deterministic for any worker count: inside a window nodes cannot influence each other (a
//! cross-node event must land at or after the window end, enforced in `schedule`), a node's own events are
//! ordered by (time, rank), and outboxes are merged sorted by (sender node, per-sender counter), so the
//! queue's FIFO tie-break no longer depends on thread timing. `workers == 1` runs the same code inline on
//! the calling thread: that *is* the sequential mode, so sequential == parallel by construction.
use std::{
    cell::{Cell, RefCell},
    cmp::Ordering as Cmp,
    collections::{BTreeMap, BinaryHeap},
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
    },
    time::{Duration, Instant},
};

pub type NodeId = u32;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimTime(pub u64); // ns; yours is `struct SimTime(Duration)`
impl SimTime {
    pub fn plus(self, d: Duration) -> SimTime {
        SimTime(
            self.0
                .saturating_add(d.as_nanos().min(u64::MAX as u128) as u64),
        )
    }
}

pub struct Msg {
    pub src: NodeId,
    pub payload: u64,
}
type Call = Box<dyn FnOnce() + Send>;
enum Kind {
    Msg(Msg),
    Call(Call),
}
struct Event {
    time: SimTime,
    dst: NodeId,
    kind: Kind,
}

/// Min-heap entry. `tie` is the FIFO counter in the world queue and the rank in a group's local heap.
struct Keyed {
    time: SimTime,
    tie: u64,
    ev: Event,
}
impl PartialEq for Keyed {
    fn eq(&self, o: &Self) -> bool {
        (self.time, self.tie) == (o.time, o.tie)
    }
}
impl Eq for Keyed {}
impl PartialOrd for Keyed {
    fn partial_cmp(&self, o: &Self) -> Option<Cmp> {
        Some(self.cmp(o))
    }
}
impl Ord for Keyed {
    fn cmp(&self, o: &Self) -> Cmp {
        (o.time, o.tie).cmp(&(self.time, self.tie)) // reversed: BinaryHeap is a max-heap
    }
}

/// The world queue (stand-in for `des_cqueue`): ordered by time, FIFO among equal times.
#[derive(Default)]
struct Cq {
    heap: BinaryHeap<Keyed>,
    fifo: u64,
}
impl Cq {
    fn push(&mut self, ev: Event) {
        let tie = self.fifo;
        self.fifo += 1;
        self.heap.push(Keyed {
            time: ev.time,
            tie,
            ev,
        });
    }
    fn peek(&self) -> Option<SimTime> {
        self.heap.peek().map(|k| k.time)
    }
    fn pop_before(&mut self, end: SimTime) -> Vec<Event> {
        let mut v = Vec::new();
        while self.heap.peek().is_some_and(|k| k.time < end) {
            v.push(self.heap.pop().unwrap().ev);
        }
        v
    }
}

/// An event produced during a window, held back until the barrier.
struct Outgoing {
    src: NodeId,
    seq: u64, // per-sender counter: with `src`, the canonical merge key
    ev: Event,
}

struct Group {
    node: NodeId,
    events: Vec<Event>, // already in queue order
}
#[derive(Default)]
struct Plan {
    done: bool,
    end: SimTime,
    groups: Vec<Mutex<Option<Group>>>,
}

pub struct NodeSlot {
    seq: AtomicU64,
    rng: AtomicU64, // one stream per node (splitmix64): independent of which thread runs the node
    handler: OnceLock<Arc<dyn Fn(&Msg) + Send + Sync>>,
    pub log: Mutex<Vec<(u64, u32, u64)>>, // test probe
}

/// Reusable barrier: spins briefly, then yields (never `std::sync::Barrier`: 10.8 µs vs 0.2 µs per
/// crossing on the test box). Returns false when the run was aborted by a panic on another worker.
struct Barrier {
    n: usize,
    arrived: AtomicUsize,
    generation: AtomicUsize,
    abort: AtomicBool,
}
impl Barrier {
    fn wait(&self) -> bool {
        let g = self.generation.load(Acquire);
        if self.arrived.fetch_add(1, AcqRel) + 1 == self.n {
            self.arrived.store(0, Relaxed);
            self.generation.fetch_add(1, Release);
        } else {
            let mut spins = 0u32;
            while self.generation.load(Acquire) == g {
                if self.abort.load(Acquire) {
                    return false;
                }
                spins += 1;
                if spins < 4000 {
                    std::hint::spin_loop()
                } else {
                    std::thread::yield_now() // more workers than cores
                }
            }
        }
        !self.abort.load(Acquire)
    }
}
/// A panicking worker would leave the others spinning at the barrier forever.
struct AbortOnPanic<'a>(&'a Barrier);
impl Drop for AbortOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.abort.store(true, Release);
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub windows: u64,
    pub events: u64,
    pub serial_ns: u64, // time the leader spent in `plan`, while everybody else waits
}

pub struct World {
    nodes: Vec<NodeSlot>,
    cq: Mutex<Cq>,
    lookahead: Duration,
    workers: usize,
    slots: Vec<Mutex<Vec<Outgoing>>>,
    plan: RwLock<Plan>,
    claim: AtomicUsize,
    barrier: Barrier,
    windows: AtomicU64,
    events: AtomicU64,
    serial_ns: AtomicU64,
}

fn splitmix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl World {
    /// `lookahead`: the minimum delay of any event that crosses nodes. Derived from the channels
    /// (`Medium::lookahead`) in the real thing.
    pub fn new(nodes: usize, workers: usize, lookahead: Duration, seed: u64) -> Arc<World> {
        assert!(lookahead > Duration::ZERO && workers >= 1);
        Arc::new(World {
            nodes: (0..nodes)
                .map(|i| NodeSlot {
                    seq: AtomicU64::new(0),
                    rng: AtomicU64::new(splitmix(seed ^ splitmix(i as u64))),
                    handler: OnceLock::new(),
                    log: Mutex::default(),
                })
                .collect(),
            cq: Mutex::default(),
            lookahead,
            workers,
            slots: (0..workers).map(|_| Mutex::default()).collect(),
            plan: RwLock::default(),
            claim: AtomicUsize::new(0),
            barrier: Barrier {
                n: workers,
                arrived: AtomicUsize::new(0),
                generation: AtomicUsize::new(0),
                abort: AtomicBool::new(false),
            },
            windows: AtomicU64::new(0),
            events: AtomicU64::new(0),
            serial_ns: AtomicU64::new(0),
        })
    }
    pub fn set_handler(&self, node: NodeId, f: impl Fn(&Msg) + Send + Sync + 'static) {
        assert!(self.nodes[node as usize].handler.set(Arc::new(f)).is_ok());
    }
    pub fn node(&self, n: NodeId) -> &NodeSlot {
        &self.nodes[n as usize]
    }
    /// Build-time scheduling (before `run`): goes straight into the queue, FIFO in call order.
    pub fn inject(&self, dst: NodeId, time: SimTime, src: NodeId, payload: u64) {
        self.cq.lock().unwrap().push(Event {
            time,
            dst,
            kind: Kind::Msg(Msg { src, payload }),
        });
    }

    /// Runs until the queue is empty or the next event is after `until`. The calling thread is worker 0.
    pub fn run(self: &Arc<Self>, until: SimTime) -> Stats {
        std::thread::scope(|s| {
            for w in 1..self.workers {
                let me = self.clone();
                s.spawn(move || me.worker(w, until));
            }
            self.worker(0, until);
        });
        Stats {
            windows: self.windows.load(Relaxed),
            events: self.events.load(Relaxed),
            serial_ns: self.serial_ns.load(Relaxed),
        }
    }

    fn worker(self: &Arc<Self>, me: usize, until: SimTime) {
        // The view is created on the worker's own thread: `Arc<WorldView>` is !Send, so a task can never
        // capture it and carry a stale one to another thread (nodes migrate between workers).
        let view = Arc::new(WorldView::new(self.clone(), me));
        let _entered = view.enter();
        let _abort = AbortOnPanic(&self.barrier);
        loop {
            if me == 0 {
                self.plan(until); // serial
            }
            if !self.barrier.wait() {
                break; // B1: the plan is published
            }
            if self.plan.read().unwrap().done {
                break;
            }
            view.execute(); // parallel
            if !self.barrier.wait() {
                break; // B2: every outbox is handed over
            }
        }
    }

    /// Leader only. Merges last window's outboxes, then pops the next window and groups it by node.
    fn plan(&self, until: SimTime) {
        let t0 = Instant::now();
        let mut all: Vec<Outgoing> = Vec::new();
        for s in &self.slots {
            all.append(&mut s.lock().unwrap());
        }
        all.sort_by_key(|o| (o.src, o.seq)); // canonical: independent of threads and of partitioning
        let mut cq = self.cq.lock().unwrap();
        for o in all {
            cq.push(o.ev);
        }
        let mut plan = self.plan.write().unwrap();
        plan.groups.clear();
        self.claim.store(0, Relaxed);
        let Some(t) = cq.peek().filter(|&t| t <= until) else {
            plan.done = true;
            return;
        };
        let end = t
            .plus(self.lookahead)
            .min(SimTime(until.0.saturating_add(1)));
        let mut by_node: BTreeMap<NodeId, Vec<Event>> = BTreeMap::new();
        for ev in cq.pop_before(end) {
            by_node.entry(ev.dst).or_default().push(ev);
        }
        plan.end = end;
        plan.groups = by_node
            .into_iter()
            .map(|(node, events)| Mutex::new(Some(Group { node, events })))
            .collect();
        self.windows.fetch_add(1, Relaxed);
        self.serial_ns
            .fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// Per-thread view. Everything a running event reads or writes through `now()`, `send()`, ... lives here, so
/// the hot path touches no shared cache line.
pub struct WorldView {
    world: Arc<World>,
    worker: usize,
    now: Cell<SimTime>, // local virtual time (LP-local clock)
    node: Cell<NodeId>, // the node whose event is running
    window_end: Cell<SimTime>,
    local: RefCell<BinaryHeap<Keyed>>, // the running group's events, incl. follow-ups inside the window
    rank: Cell<u64>,
    outbox: RefCell<Vec<Outgoing>>,
    count: Cell<u64>,
}

thread_local! {
    static VIEW: RefCell<Option<Arc<WorldView>>> = const { RefCell::new(None) };
}
pub struct Entered;
impl Drop for Entered {
    fn drop(&mut self) {
        VIEW.with(|v| *v.borrow_mut() = None);
    }
}
/// Runs `f` on this thread's view, without cloning the `Arc`.
pub fn with_view<R>(f: impl FnOnce(&WorldView) -> R) -> R {
    VIEW.with(|v| {
        f(v.borrow()
            .as_deref()
            .expect("no WorldView entered on this thread"))
    })
}
pub fn now() -> SimTime {
    with_view(|v| v.now.get())
}
pub fn this_node() -> NodeId {
    with_view(|v| v.node.get())
}
pub fn send(dst: NodeId, delay: Duration, payload: u64) {
    with_view(|v| {
        let kind = Kind::Msg(Msg {
            src: v.node.get(),
            payload,
        });
        v.schedule(dst, v.now.get().plus(delay), kind)
    })
}
/// A timer on the current node. Zero delay is fine: it stays inside the node.
pub fn after(delay: Duration, f: impl FnOnce() + Send + 'static) {
    with_view(|v| {
        v.schedule(
            v.node.get(),
            v.now.get().plus(delay),
            Kind::Call(Box::new(f)),
        )
    })
}
/// The current node's random stream.
pub fn rand() -> u64 {
    with_view(|v| {
        let s = &v.world.nodes[v.node.get() as usize].rng;
        splitmix(s.fetch_add(0x9E37_79B9_7F4A_7C15, Relaxed))
    })
}

impl WorldView {
    fn new(world: Arc<World>, worker: usize) -> Self {
        WorldView {
            world,
            worker,
            now: Cell::new(SimTime(0)),
            node: Cell::new(0),
            window_end: Cell::new(SimTime(0)),
            local: RefCell::default(),
            rank: Cell::new(0),
            outbox: RefCell::default(),
            count: Cell::new(0),
        }
    }
    fn enter(self: &Arc<Self>) -> Entered {
        VIEW.with(|v| {
            let mut v = v.borrow_mut();
            assert!(v.is_none(), "a view is already entered on this thread");
            *v = Some(self.clone());
        });
        Entered
    }

    /// The only place an event is created while running. Decides local (inside the window) or outbox.
    fn schedule(&self, dst: NodeId, time: SimTime, kind: Kind) {
        let src = self.node.get();
        debug_assert!(time >= self.now.get());
        let seq = self.world.nodes[src as usize].seq.fetch_add(1, Relaxed);
        let (end, ev) = (self.window_end.get(), Event { time, dst, kind });
        if dst == src && time < end {
            let tie = self.rank.get();
            self.rank.set(tie + 1);
            self.local.borrow_mut().push(Keyed { time, tie, ev });
        } else {
            assert!(
                dst == src || time >= end,
                "lookahead violation: node {src} -> node {dst} at {time:?}, inside the window ending at {end:?}"
            );
            self.outbox.borrow_mut().push(Outgoing { src, seq, ev });
        }
    }

    fn execute(&self) {
        let w = &self.world;
        let plan = w.plan.read().unwrap();
        self.window_end.set(plan.end);
        while let Some(slot) = plan.groups.get(w.claim.fetch_add(1, Relaxed)) {
            let g = slot
                .lock()
                .unwrap()
                .take()
                .expect("a group is claimed once");
            self.run_group(g);
        }
        w.events.fetch_add(self.count.take(), Relaxed);
        *w.slots[self.worker].lock().unwrap() = std::mem::take(&mut *self.outbox.borrow_mut());
    }

    fn run_group(&self, g: Group) {
        self.node.set(g.node);
        let n = g.events.len() as u64;
        self.local
            .borrow_mut()
            .extend(g.events.into_iter().enumerate().map(|(i, ev)| Keyed {
                time: ev.time,
                tie: i as u64,
                ev,
            }));
        self.rank.set(n); // follow-ups queue behind what was already there at the same time
        loop {
            let next = self.local.borrow_mut().pop(); // the borrow ends before the handler runs
            let Some(Keyed { time, ev, .. }) = next else {
                break;
            };
            self.now.set(time);
            self.count.set(self.count.get() + 1);
            match ev.kind {
                Kind::Msg(m) => {
                    let h = self.world.nodes[ev.dst as usize]
                        .handler
                        .get()
                        .expect("node has no handler");
                    h(&m)
                }
                Kind::Call(f) => f(),
            }
            // real node: `node.exec.drain()`; `Drain::Leftover` => `after(Duration::ZERO, drain_again)`
        }
    }
}

// ---- checks ----------------------------------------------------------------------------------------

const L: Duration = Duration::from_nanos(1_000);

/// Random traffic with a few distinct delays, so equal arrival times at one receiver are common.
fn build(nodes: usize, workers: usize, ttl: u64, fanout: u64) -> Arc<World> {
    let w = World::new(nodes, workers, L, 42);
    // SCHED_WORK_NS=1500 makes every event cost that much, like a real node activation
    let work: u64 = std::env::var("SCHED_WORK_NS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    for n in 0..nodes as NodeId {
        w.set_handler(n, move |m: &Msg| {
            let t0 = Instant::now();
            while (t0.elapsed().as_nanos() as u64) < work {}
            let (me, t) = (this_node(), now());
            with_view(|v| {
                v.world
                    .node(me)
                    .log
                    .lock()
                    .unwrap()
                    .push((t.0, m.src, m.payload))
            });
            if m.payload & 0xFFFF > 0 {
                let r = rand();
                let dst = ((r >> 8) % nodes as u64) as NodeId;
                send(
                    dst,
                    L + Duration::from_nanos((r >> 40) % 3 * 500),
                    m.payload - 1,
                );
            }
        });
    }
    for n in 0..nodes as NodeId {
        for k in 0..fanout {
            w.inject(n, SimTime(0), n, (k << 16) | ttl);
        }
    }
    w
}

fn fingerprint(w: &World, nodes: usize) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for n in 0..nodes as NodeId {
        let log = w.node(n).log.lock().unwrap();
        assert!(
            log.windows(2).all(|p| p[0].0 <= p[1].0),
            "node {n}: time went backwards"
        );
        for (t, s, p) in log.iter() {
            for x in [*t, *s as u64, *p] {
                h = (h ^ x).wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    h
}

fn main() {
    let (nodes, ttl, fanout) = (300usize, 40u64, 4u64);
    let expect = nodes as u64 * fanout * (ttl + 1);
    println!("{nodes} nodes, lookahead {L:?}, {expect} events");
    let mut reference = None;
    for workers in [1usize, 2, 3, 4] {
        let w = build(nodes, workers, ttl, fanout);
        let t = Instant::now();
        let st = w.run(SimTime(u64::MAX - 1));
        let el = t.elapsed();
        let fp = fingerprint(&w, nodes);
        assert_eq!(st.events, expect);
        println!(
            "workers={workers}  events/window={:6.1}  {:5.0} ns/event  serial plan {:4.1}%  fingerprint {fp:016x}",
            st.events as f64 / st.windows as f64,
            el.as_nanos() as f64 / st.events as f64,
            100.0 * st.serial_ns as f64 / el.as_nanos() as f64,
        );
        assert_eq!(
            *reference.get_or_insert(fp),
            fp,
            "workers={workers} differs from the sequential run"
        );
    }
    for workers in [2usize, 4] {
        for _ in 0..20 {
            let w = build(nodes, workers, ttl, fanout);
            w.run(SimTime(u64::MAX - 1));
            assert_eq!(
                Some(fingerprint(&w, nodes)),
                reference,
                "workers={workers} is not repeatable"
            );
        }
    }
    println!(
        "sequential == parallel for 1/2/3/4 workers, and 20 repeats each for 2 and 4: identical"
    );

    // a lookahead violation must stop every worker, not hang them at the barrier
    std::panic::set_hook(Box::new(|_| {}));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let w = World::new(8, 2, L, 1);
        for n in 0..8 {
            w.set_handler(n, |m: &Msg| send((this_node() + 1) % 8, L / 2, m.payload)); // too short
            w.inject(n, SimTime(0), n, 0);
        }
        tx.send(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.run(SimTime(1_000_000))))
                .is_err(),
        )
        .ok();
    });
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(panicked) => {
            println!("lookahead violation: run aborted with a panic = {panicked}, no hang")
        }
        Err(_) => panic!("run hung after a panic on a worker"),
    }
}
