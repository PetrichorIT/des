// use std::{
//     cell::{Cell, RefCell},
//     cmp::Ordering,
//     collections::BinaryHeap,
//     sync::{
//         Arc, Mutex, OnceLock,
//         atomic::{
//             AtomicBool, AtomicU64, AtomicUsize,
//             Ordering::{AcqRel, Acquire, Relaxed, Release},
//         },
//     },
//     time::{Duration, Instant},
// };
//
// use crate::{
//     net::{Channel, message::Endpoint},
//     node::NodeId,
//     time::SimTime,
// };
//
// #[derive(Debug)]
// pub struct Partition {
//     pub lp_of: Vec<usize>,
//     pub lps: usize,
//     /// `la[i][j]`: smallest lookahead of any channel pair from LP `i` to LP `j` (ns, `INF` = no channel).
//     pub la: Vec<Vec<u64>>,
//     /// The threshold that was used: every cut channel has at least this lookahead.
//     pub threshold: u64,
//     pub components: usize,
// }
//
// struct Summary {
//     members: Vec<Endpoint>,
//     stateful: bool,
//     min_la: u64,
// }
//
// const INF: u64 = u64::MAX;
//
// fn summarise(chan: &Channel) -> Option<Summary> {
//     let (mut stateful, mut min_la, mut any) = (false, INF, false);
//     for &a in &chan.endpoints() {
//         for &b in &chan.endpoints() {
//             if a != b && chan.is_connected(&a, &b) {
//                 any = true;
//                 match chan
//                     .medium()
//                     .lookahead(&a, &b)
//                     .filter(|d| *d > Duration::ZERO)
//                 {
//                     Some(d) => min_la = min_la.min(d.as_nanos() as u64),
//                     None => stateful = true,
//                 }
//             }
//         }
//     }
//     any.then(|| Summary {
//         members: chan.endpoints(),
//         stateful,
//         min_la,
//     })
// }
//
// fn find(p: &mut [usize], x: usize) -> usize {
//     let mut r = x;
//     while p[r] != r {
//         r = p[r];
//     }
//     let mut x = x;
//     while p[x] != r {
//         (p[x], x) = (r, p[x]);
//     }
//     r
// }
//
// /// Component id per node (numbered by smallest member) and the component count.
// fn components(nodes: usize, ch: &[Summary], lstar: u64) -> (Vec<usize>, usize) {
//     let mut p: Vec<usize> = (0..nodes).collect();
//     for c in ch.iter().filter(|c| c.stateful || c.min_la < lstar) {
//         for w in c.members.windows(2) {
//             let (a, b) = (
//                 find(&mut p, w[0].owner.node as usize),
//                 find(&mut p, w[1].owner.node as usize),
//             );
//             p[a.max(b)] = a.min(b);
//         }
//     }
//     let mut id = vec![usize::MAX; nodes];
//     let (mut out, mut n) = (vec![0; nodes], 0);
//     for v in 0..nodes {
//         let r = find(&mut p, v);
//         if id[r] == usize::MAX {
//             id[r] = n;
//             n += 1;
//         }
//         out[v] = id[r];
//     }
//     (out, n)
// }
//
// pub fn partition(nodes: usize, channels: &[Channel], want: usize) -> Partition {
//     let sums: Vec<Summary> = channels.iter().filter_map(summarise).collect();
//     let mut cands: Vec<u64> = sums
//         .iter()
//         .filter(|s| s.min_la < INF)
//         .map(|s| s.min_la)
//         .collect();
//     cands.sort_unstable_by(|a, b| b.cmp(a));
//     cands.dedup();
//     cands.insert(0, INF); // glue everything that has a channel
//
//     let (mut threshold, (mut comp, mut count)) = (INF, components(nodes, &sums, INF));
//     for &l in &cands {
//         (threshold, (comp, count)) = (l, components(nodes, &sums, l));
//         if count >= want {
//             break; // the largest threshold that still leaves enough components
//         }
//     }
//
//     let lps = want.min(count).max(1);
//     let mut weight = vec![0usize; count];
//     comp.iter().for_each(|&c| weight[c] += 1);
//
//     let mut order: Vec<usize> = (0..count).collect();
//     order.sort_by_key(|&c| (std::cmp::Reverse(weight[c]), c));
//
//     let (mut load, mut lp_of_comp) = (vec![0usize; lps], vec![0usize; count]);
//     for c in order {
//         let lp = (0..lps).min_by_key(|&l| (load[l], l)).unwrap();
//         (lp_of_comp[c], load[lp]) = (lp, load[lp] + weight[c]);
//     }
//
//     let lp_of: Vec<usize> = comp.iter().map(|&c| lp_of_comp[c]).collect();
//     let mut la = vec![vec![INF; lps]; lps];
//     for chan in channels {
//         for &a in &chan.endpoints() {
//             for &b in &chan.endpoints() {
//                 let (i, j) = (lp_of[a.owner.node as usize], lp_of[b.owner.node as usize]);
//                 if a != b && i != j && chan.is_connected(&a, &b) {
//                     let d = chan
//                         .medium()
//                         .lookahead(&a, &b)
//                         .filter(|d| *d > Duration::ZERO);
//                     let d = d.expect("a stateful channel was cut: the partitioner has a bug");
//                     la[i][j] = la[i][j].min(d.as_nanos() as u64);
//                 }
//             }
//         }
//     }
//
//     Partition {
//         lp_of,
//         lps,
//         la,
//         threshold,
//         components: count,
//     }
// }
//
// struct Event {
//     time: SimTime,
//     src: NodeId,
//     seq: u64,
//     dst: NodeId,
// }
// impl Event {
//     fn key(&self) -> (SimTime, NodeId, u64) {
//         (self.time, self.src, self.seq)
//     }
// }
// impl PartialEq for Event {
//     fn eq(&self, o: &Self) -> bool {
//         self.key() == o.key()
//     }
// }
// impl Eq for Event {}
// impl PartialOrd for Event {
//     fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
//         Some(self.cmp(o))
//     }
// }
// impl Ord for Event {
//     fn cmp(&self, o: &Self) -> Ordering {
//         o.key().cmp(&self.key()) // reversed: BinaryHeap is a max-heap
//     }
// }
//
// /// One directed LP pair.
// #[derive(Default)]
// struct Link {
//     events: Mutex<Vec<Event>>,
//     promise: AtomicU64, // NullMessage only: monotone, written by the sender LP
// }
//
// pub struct NodeSlot {
//     seq: AtomicU64,
//     rng: AtomicU64,
//     handler: OnceLock<Arc<dyn Fn() + Send + Sync>>,
//     pub log: Mutex<Vec<(u64, u32, u64)>>, // test probe
// }
//
// fn splitmix(mut z: u64) -> u64 {
//     z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
//     z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
//     z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
//     z ^ (z >> 31)
// }
//
// struct Barrier {
//     n: usize,
//     arrived: AtomicUsize,
//     generation: AtomicUsize,
//     abort: AtomicBool,
// }
// impl Barrier {
//     /// False when another worker panicked.
//     fn wait(&self) -> bool {
//         let g = self.generation.load(Acquire);
//         if self.arrived.fetch_add(1, AcqRel) + 1 == self.n {
//             self.arrived.store(0, Relaxed);
//             self.generation.fetch_add(1, Release);
//         } else {
//             let mut spins = 0u32;
//             while self.generation.load(Acquire) == g {
//                 if self.abort.load(Acquire) {
//                     return false;
//                 }
//                 spins += 1;
//                 if spins < 4000 {
//                     std::hint::spin_loop()
//                 } else {
//                     std::thread::yield_now()
//                 }
//             }
//         }
//         !self.abort.load(Acquire)
//     }
// }
//
// struct AbortOnPanic<'a>(&'a Barrier);
// impl Drop for AbortOnPanic<'_> {
//     fn drop(&mut self) {
//         if std::thread::panicking() {
//             self.0.abort.store(true, Release);
//         }
//     }
// }
//
// #[derive(Debug, Clone, Copy, PartialEq, Eq)]
// pub enum Protocol {
//     GlobalWindow,
//     LpHorizon,
//     NullMessage,
// }
//
// #[derive(Debug, Default, Clone)]
// pub struct Stats {
//     pub rounds: u64, // barrier rounds (0 for NullMessage)
//     pub events: u64,
//     pub nulls: u64, // promise updates (NullMessage)
//     pub last_time: u64,
//     pub per_lp: Vec<u64>,
//     /// Time each LP spent running events (the rest is waiting), ns.
//     pub busy_ns: Vec<u64>,
// }
//
// pub struct World {
//     nodes: Vec<NodeSlot>,
//     channels: Vec<Channel>,
//     pub part: Partition,
//     sync: Protocol,
//     min_la: u64,
//     initial: Mutex<Vec<Vec<Event>>>,
//     mail: Vec<Vec<Link>>,
//     next: Vec<AtomicU64>,
//     barrier: Barrier,
//     rounds: AtomicU64,
//     events: AtomicU64,
//     nulls: AtomicU64,
//     last_time: AtomicU64,
//     per_lp: Vec<AtomicU64>,
//     busy: Vec<AtomicU64>,
// }
//
// impl World {
//     pub fn new(
//         nodes: usize,
//         channels: Vec<Channel>,
//         workers: usize,
//         sync: Protocol,
//         seed: u64,
//     ) -> Arc<World> {
//         let part = partition(nodes, &channels, workers.max(1));
//         let k = part.lps;
//         let min_la = part.la.iter().flatten().copied().min().unwrap_or(INF);
//         Arc::new(World {
//             nodes: (0..nodes)
//                 .map(|i| NodeSlot {
//                     seq: AtomicU64::new(0),
//                     rng: AtomicU64::new(splitmix(seed ^ splitmix(i as u64))),
//                     handler: OnceLock::new(),
//                     log: Mutex::default(),
//                 })
//                 .collect(),
//             channels,
//             sync,
//             min_la,
//             initial: Mutex::new((0..k).map(|_| Vec::new()).collect()),
//             mail: (0..k)
//                 .map(|_| (0..k).map(|_| Link::default()).collect())
//                 .collect(),
//             next: (0..k).map(|_| AtomicU64::new(INF)).collect(),
//             barrier: Barrier {
//                 n: k,
//                 arrived: AtomicUsize::new(0),
//                 generation: AtomicUsize::new(0),
//                 abort: AtomicBool::new(false),
//             },
//             rounds: AtomicU64::new(0),
//             events: AtomicU64::new(0),
//             nulls: AtomicU64::new(0),
//             last_time: AtomicU64::new(0),
//             per_lp: (0..k).map(|_| AtomicU64::new(0)).collect(),
//             busy: (0..k).map(|_| AtomicU64::new(0)).collect(),
//             part,
//         })
//     }
//     pub fn set_handler(&self, node: NodeId, f: impl Fn() + Send + Sync + 'static) {
//         assert!(self.nodes[node as usize].handler.set(Arc::new(f)).is_ok());
//     }
//
//     pub fn node(&self, n: NodeId) -> &NodeSlot {
//         &self.nodes[n as usize]
//     }
//
//     /// Build-time scheduling: queued in the destination's LP, keyed like any other event.
//     pub fn inject(&self, dst: NodeId, time: SimTime, src: NodeId, payload: u64) {
//         let seq = self.nodes[src as usize].seq.fetch_add(1, Relaxed);
//         let lp = self.part.lp_of[dst as usize];
//         // let kind = Kind::Msg(Msg { src, payload });
//         self.initial.lock().unwrap()[lp].push(Event {
//             time,
//             src,
//             seq,
//             dst,
//             // kind,
//         });
//     }
//
//     /// Runs every event with `time <= until`. The calling thread is LP 0.
//     pub fn run(self: &Arc<Self>, until: SimTime) -> Stats {
//         std::thread::scope(|s| {
//             for lp in 1..self.part.lps {
//                 let me = self.clone();
//                 s.spawn(move || me.worker(lp, until.0));
//             }
//             self.worker(0, until.0);
//         });
//         Stats {
//             rounds: self.rounds.load(Relaxed),
//             events: self.events.load(Relaxed),
//             nulls: self.nulls.load(Relaxed),
//             last_time: self.last_time.load(Relaxed),
//             per_lp: self.per_lp.iter().map(|c| c.load(Relaxed)).collect(),
//             busy_ns: self.busy.iter().map(|c| c.load(Relaxed)).collect(),
//         }
//     }
//
//     fn worker(self: &Arc<Self>, lp: usize, until: u64) {
//         let view = Arc::new(WorldView::new(self.clone(), lp));
//         let _entered = view.enter();
//         let _abort = AbortOnPanic(&self.barrier);
//         match self.sync {
//             Protocol::NullMessage => self.run_null(&view, until),
//             mode => self.run_rounds(&view, until, mode),
//         }
//         self.events.fetch_add(view.count.get(), Relaxed);
//         self.per_lp[lp].store(view.count.get(), Relaxed);
//         self.busy[lp].store(view.busy.get(), Relaxed);
//         self.last_time.fetch_max(view.last.get().0, Relaxed);
//     }
//
//     /// `GlobalWindow` and `LpHorizon`: identical except for the horizon formula.
//     fn run_rounds(&self, view: &WorldView, until: u64, mode: Protocol) {
//         let (lp, k) = (view.lp, self.part.lps);
//         loop {
//             view.drain_inputs();
//             self.next[lp].store(view.next_time(), Release);
//
//             if !self.barrier.wait() {
//                 return; // B1: every LP's next event time is published
//             }
//
//             let nexts: Vec<u64> = self.next.iter().map(|n| n.load(Acquire)).collect();
//             let t = nexts.iter().copied().min().unwrap();
//             if t > until {
//                 return; // every LP reads the same numbers: all leave together
//             }
//             let horizon = match mode {
//                 Protocol::GlobalWindow => t.saturating_add(self.min_la),
//                 Protocol::LpHorizon => (0..k)
//                     .filter(|&i| i != lp)
//                     .map(|i| nexts[i].saturating_add(self.part.la[i][lp]))
//                     .min()
//                     .unwrap_or(INF),
//                 _ => unreachable!(),
//             };
//
//             view.run_until(horizon.min(until.saturating_add(1)));
//             view.flush();
//
//             if lp == 0 {
//                 self.rounds.fetch_add(1, Relaxed);
//             }
//
//             if !self.barrier.wait() {
//                 return; // B2: every mailbox is complete
//             }
//         }
//     }
//
//     /// Chandy-Misra-Bryant with null messages; no barriers.
//     fn run_null(&self, view: &WorldView, until: u64) {
//         let (me, k) = (view.lp, self.part.lps);
//         let la = &self.part.la;
//
//         let inputs: Vec<usize> = (0..k).filter(|&i| i != me && la[i][me] < INF).collect();
//         let outputs: Vec<usize> = (0..k).filter(|&j| j != me && la[me][j] < INF).collect();
//
//         let (mut clock, mut sent) = (vec![0u64; k], vec![0u64; k]);
//         let (mut idle, mut nulls) = (0u32, 0u64);
//
//         let publish = |e: u64, finished: bool, sent: &mut [u64], nulls: &mut u64| {
//             let mut any = false;
//             for &j in &outputs {
//                 let p = if finished {
//                     INF
//                 } else {
//                     e.saturating_add(la[me][j])
//                 };
//                 if p > sent[j] {
//                     self.mail[me][j].promise.store(p, Release);
//                     sent[j] = p;
//                     *nulls += 1;
//                     any = true;
//                 }
//             }
//             any
//         };
//
//         loop {
//             let mut progressed = false;
//             for &i in &inputs {
//                 let p = self.mail[i][me].promise.load(Acquire); // promise first, mailbox second
//                 view.drain_link(i);
//                 if p > clock[i] {
//                     (clock[i], progressed) = (p, true);
//                 }
//             }
//
//             let safe = inputs.iter().map(|&i| clock[i]).min().unwrap_or(INF);
//
//             // Promise BEFORE the pass: everything this pass runs is at or after `pre`, so my outputs
//             // can already move to `pre + la`. Publishing only afterwards leaves the peer a whole
//             // window behind and the two LPs take turns instead of overlapping.
//             let pre = safe.min(view.next_time());
//             progressed |= publish(pre, false, &mut sent, &mut nulls);
//             progressed |= view.run_until(safe.min(until.saturating_add(1))) > 0;
//             view.flush(); // the events are in the mailboxes before the promise that covers them
//
//             let e = safe.min(view.next_time()); // nothing I run from now on is earlier than this
//             let finished = e > until;
//             progressed |= publish(e, finished, &mut sent, &mut nulls);
//             if finished || self.barrier.abort.load(Acquire) {
//                 break;
//             }
//
//             if progressed {
//                 idle = 0;
//             } else {
//                 idle += 1;
//                 if idle < 200 {
//                     std::hint::spin_loop()
//                 } else {
//                     std::thread::yield_now()
//                 }
//             }
//         }
//
//         self.nulls.fetch_add(nulls, Relaxed);
//     }
// }
//
// // ---- the per-thread view ----------------------------------------------------------------------------
//
// pub struct WorldView {
//     world: Arc<World>,
//     lp: usize,
//     now: Cell<SimTime>,
//     node: Cell<NodeId>,
//     queue: RefCell<BinaryHeap<Event>>,
//     out: RefCell<Vec<Vec<Event>>>, // per destination LP, flushed once per pass
//     count: Cell<u64>,
//     last: Cell<SimTime>,
//     busy: Cell<u64>,
// }
//
// thread_local! {
//     static VIEW: RefCell<Option<Arc<WorldView>>> = const { RefCell::new(None) };
// }
//
// pub struct Entered;
// impl Drop for Entered {
//     fn drop(&mut self) {
//         VIEW.with(|v| *v.borrow_mut() = None);
//     }
// }
//
// pub fn with_view<R>(f: impl FnOnce(&WorldView) -> R) -> R {
//     VIEW.with(|v| {
//         f(v.borrow()
//             .as_deref()
//             .expect("no WorldView entered on this thread"))
//     })
// }
//
// pub fn now() -> SimTime {
//     with_view(|v| v.now.get())
// }
// pub fn this_node() -> NodeId {
//     with_view(|v| v.node.get())
// }
// pub fn rand() -> u64 {
//     with_view(|v| v.rand())
// }
//
// // /// Sends on a channel; the medium decides the delay. This is the only way to reach another node.
// // pub fn send_on(chan: usize, dst: NodeId, payload: u64) {
// //     with_view(|v| {
// //         let (src, now) = (v.node.get(), v.now.get());
// //         let c = &v.world.channels[chan];
// //         assert!(
// //             c.medium.is_connected(src, dst),
// //             "node {src} is not connected to node {dst} on channel {chan}"
// //         );
// //         let r = v.rand(); // always drawn, so the stream does not depend on the medium
// //         let d = c.medium.delay(src, dst, now, r);
// //         if let Some(l) = c.medium.lookahead(src, dst) {
// //             assert!(
// //                 d >= l,
// //                 "channel {chan} broke its lookahead: delay {d:?} < {l:?}"
// //             );
// //         }
// //         v.schedule(dst, now.plus(d), Kind::Msg(Msg { src, payload }));
// //     })
// // }
// // /// A timer on the current node; zero delay is fine.
// // #[allow(dead_code)]
// // pub fn after(delay: Duration, f: impl FnOnce() + Send + 'static) {
// //     with_view(|v| {
// //         v.schedule(
// //             v.node.get(),
// //             v.now.get().plus(delay),
// //             Kind::Call(Box::new(f)),
// //         )
// //     })
// // }
//
// impl WorldView {
//     fn new(world: Arc<World>, lp: usize) -> Self {
//         let queue: BinaryHeap<Event> =
//             std::mem::take(&mut world.initial.lock().unwrap()[lp]).into();
//         let k = world.part.lps;
//         WorldView {
//             world,
//             lp,
//             now: Cell::new(SimTime(0)),
//             node: Cell::new(0),
//             queue: RefCell::new(queue),
//             out: RefCell::new((0..k).map(|_| Vec::new()).collect()),
//             count: Cell::new(0),
//             last: Cell::new(SimTime(0)),
//             busy: Cell::new(0),
//         }
//     }
//     fn enter(self: &Arc<Self>) -> Entered {
//         VIEW.with(|v| {
//             let mut v = v.borrow_mut();
//             assert!(v.is_none(), "a view is already entered on this thread");
//             *v = Some(self.clone());
//         });
//         Entered
//     }
//     fn rand(&self) -> u64 {
//         let s = &self.world.nodes[self.node.get() as usize].rng;
//         splitmix(s.fetch_add(0x9E37_79B9_7F4A_7C15, Relaxed))
//     }
//
//     /// Every event is created here. Same LP: straight into the queue. Other LP: held back until `flush`.
//     fn schedule(&self, dst: NodeId, time: SimTime) {
//         let src = self.node.get();
//         let seq = self.world.nodes[src as usize].seq.fetch_add(1, Relaxed);
//         let ev = Event {
//             time,
//             src,
//             seq,
//             dst,
//         };
//         let dst_lp = self.world.part.lp_of[dst as usize];
//         if dst_lp == self.lp {
//             self.queue.borrow_mut().push(ev);
//         } else {
//             let la = self.world.part.la[self.lp][dst_lp];
//             assert!(
//                 time.0 >= self.now.get().0.saturating_add(la),
//                 "lookahead violation: node {src} (LP {}) -> node {dst} (LP {dst_lp}) at {time:?}, now {:?}, lookahead {la} ns",
//                 self.lp,
//                 self.now.get()
//             );
//             self.out.borrow_mut()[dst_lp].push(ev);
//         }
//     }
//
//     fn flush(&self) {
//         let mut out = self.out.borrow_mut();
//         for (j, v) in out.iter_mut().enumerate() {
//             if !v.is_empty() {
//                 self.world.mail[self.lp][j].events.lock().unwrap().append(v);
//             }
//         }
//     }
//
//     fn drain_link(&self, from: usize) {
//         let mut q = self.queue.borrow_mut();
//         q.extend(std::mem::take(
//             &mut *self.world.mail[from][self.lp].events.lock().unwrap(),
//         ));
//     }
//     fn drain_inputs(&self) {
//         for i in (0..self.world.part.lps).filter(|&i| i != self.lp) {
//             self.drain_link(i);
//         }
//     }
//     fn next_time(&self) -> u64 {
//         self.queue.borrow().peek().map_or(INF, |e| e.time.0)
//     }
//
//     /// Runs the queue's events with `time < horizon`, in key order. Returns how many.
//     fn run_until(&self, horizon: u64) -> u64 {
//         let t0 = Instant::now();
//         let n = self.run_until_inner(horizon);
//         self.busy
//             .set(self.busy.get() + t0.elapsed().as_nanos() as u64);
//         n
//     }
//
//     fn run_until_inner(&self, horizon: u64) -> u64 {
//         let mut n = 0;
//         loop {
//             let ev = {
//                 let mut q = self.queue.borrow_mut(); // released before the handler runs
//                 match q.peek() {
//                     Some(e) if e.time.0 < horizon => q.pop(),
//                     _ => None,
//                 }
//             };
//             let Some(ev) = ev else { return n };
//             assert!(
//                 ev.time >= self.now.get(),
//                 "LP {}: time went backwards",
//                 self.lp
//             );
//             self.node.set(ev.dst);
//             self.now.set(ev.time);
//             self.last.set(ev.time);
//             self.count.set(self.count.get() + 1);
//             n += 1;
//
//             let h = self.world.nodes[ev.dst as usize]
//                 .handler
//                 .get()
//                 .expect("node has no handler")();
//             // match ev.kind {
//             //     Kind::Msg(m) => {
//             //         let h = self.world.nodes[ev.dst as usize]
//             //             .handler
//             //             .get()
//             //             .expect("node has no handler");
//             //         h()
//             //     }
//             //     Kind::Call(f) => f(),
//             // }
//         }
//     }
// }
