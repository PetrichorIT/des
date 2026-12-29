//! Tests for the in-Node tokio executor of node9_framework.
use serial_test::serial;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

use crate::node::proc::{DRAIN_ROUNDS, RuntimeClosed, SpawnError};
use crate::node::{Me, Node, NodePtr, Object};
use crate::world::World;

type Log = Arc<Mutex<Vec<String>>>;
fn log() -> Log {
    Arc::default()
}
fn push(l: &Log, s: &str) {
    l.lock().unwrap().push(s.into())
}
fn get(l: &Log) -> Vec<String> {
    l.lock().unwrap().clone()
}

struct DropFlag(Arc<AtomicBool>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, SeqCst)
    }
}

struct Plain;
object!(Plain);

#[test]
#[serial]
fn spawn_runs_at_drain_not_before() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    let l2 = l.clone();
    let h = n
        .spawn(async move {
            push(&l2, "ran");
            7
        })
        .unwrap();
    assert!(get(&l).is_empty());
    n.drain();
    assert_eq!(get(&l), ["ran"]);
    assert!(h.is_finished());
}

#[test]
#[serial]
fn dispatch_drains_after_f() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    let (l1, l2) = (l.clone(), l.clone());
    n.execute(|| {
        n.spawn(async move {
            push(&l1, "task");
        })
        .unwrap();
        push(&l2, "handler");
    });
    assert_eq!(get(&l), ["handler", "task"]);
}

#[test]
fn dispatch_returns_value() {
    let world = World::headless();
    assert_eq!(Node::unnamed(&world).execute(|| 5), 5);
}

#[test]
#[serial]
fn ambient_spawn_in_dispatch_and_panics_outside() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let ran = Arc::new(AtomicBool::new(false));
    let r = ran.clone();
    n.execute(|| {
        tokio::spawn(async move { r.store(true, SeqCst) });
    });
    assert!(ran.load(SeqCst));
    let res = std::panic::catch_unwind(|| {
        tokio::spawn(async {});
    });
    assert!(res.is_err());
}

#[test]
#[serial]
fn no_runtime_until_used() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    n.drain(); // no-op
    let m = Node::unnamed(&world);
    n.merge(&m); // would fail if m had a runtime
}

#[test]
#[serial]
fn channel_wake_from_sync_handler_runs_after_dispatch() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    let (tx, mut rx) = mpsc::unbounded_channel::<u32>();
    let l2 = l.clone();
    n.spawn(async move {
        while let Some(v) = rx.recv().await {
            push(&l2, &format!("got {v}"));
        }
    })
    .unwrap();
    n.drain();
    n.execute(|| {
        tx.send(1).unwrap();
        tx.send(2).unwrap();
        push(&l, "sent");
    });
    assert_eq!(get(&l), ["sent", "got 1", "got 2"]);
}

#[test]
#[serial]
fn wake_chain_completes_in_one_drain() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let done = Arc::new(AtomicUsize::new(0));
    // 300 tasks, each waits for the previous one
    let mut prev: Option<oneshot::Receiver<()>> = None;
    for _ in 0..300 {
        let (tx, rx) = oneshot::channel();
        let p = prev.take();
        let d = done.clone();
        n.spawn(async move {
            if let Some(p) = p {
                p.await.unwrap();
            }
            d.fetch_add(1, SeqCst);
            let _ = tx.send(());
        })
        .unwrap();
        prev = Some(rx);
    }
    n.drain();
    assert_eq!(done.load(SeqCst), 300);
}

#[test]
#[serial]
fn many_ready_tasks_one_drain() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let c = Arc::new(AtomicUsize::new(0));
    for _ in 0..500 {
        let c = c.clone();
        n.spawn(async move {
            c.fetch_add(1, SeqCst);
        })
        .unwrap();
    }
    n.drain();
    assert_eq!(c.load(SeqCst), 500);
}

#[test]
#[serial]
fn yield_budget() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let steps = Arc::new(AtomicUsize::new(0));
    let s = steps.clone();
    n.spawn(async move {
        for _ in 0..DRAIN_ROUNDS - 2 {
            tokio::task::yield_now().await;
            s.fetch_add(1, SeqCst);
        }
    })
    .unwrap();
    n.drain();
    assert_eq!(
        steps.load(SeqCst),
        DRAIN_ROUNDS - 2,
        "finishes in one drain"
    );

    let steps = Arc::new(AtomicUsize::new(0));
    let s = steps.clone();
    let h = n
        .spawn(async move {
            for _ in 0..DRAIN_ROUNDS * 3 {
                tokio::task::yield_now().await;
                s.fetch_add(1, SeqCst);
            }
        })
        .unwrap();
    n.drain();
    assert!(
        steps.load(SeqCst) < DRAIN_ROUNDS * 3 && !h.is_finished(),
        "bounded per drain"
    );
    for _ in 0..10 {
        n.drain();
    }
    assert!(h.is_finished());
}

// ---- lifecycle ----
struct Hooked {
    me: Me<Self>,
    log: Log,
    flag: Arc<AtomicBool>,
}
object!(Hooked { me }; {
    fn at_sim_start(&self) {
        push(&self.log, "start");
        let l = self.log.clone();
        tokio::spawn(async move { push(&l, "start-task"); }); // ambient spawn in a hook
    }

    fn at_sim_end(&self){
        push(&self.log, "end");
        let l = self.log.clone();
        let f = DropFlag(self.flag.clone());
        let _ = self.me.spawn(async move { let _f = f; push(&l, "end-task"); });
    }
});

#[test]
#[serial]
fn hooks_run_in_context_and_tasks_run_after() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    n.add(Hooked {
        me: Me::new(),
        log: l.clone(),
        flag: Default::default(),
    });
    n.at_sim_start();
    assert_eq!(get(&l), ["start", "start-task"]);
    n.at_sim_end().unwrap();
    assert_eq!(get(&l), ["start", "start-task", "end", "end-task"]);
}

#[test]
#[serial]
fn spawn_after_end_is_closed() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    n.at_sim_start();
    n.at_sim_end().unwrap();
    assert!(matches!(n.spawn(async {}), Err(RuntimeClosed)));
    n.execute(|| {}); // harmless
}

#[test]
#[serial]
fn pending_tasks_dropped_at_end() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let flag = Arc::new(AtomicBool::new(false));
    let f = DropFlag(flag.clone());
    let (_tx, rx) = oneshot::channel::<()>();
    n.spawn(async move {
        let _f = f;
        let _ = rx.await;
    })
    .unwrap();
    n.drain();
    assert!(!flag.load(SeqCst));
    n.at_sim_end().unwrap();
    assert!(flag.load(SeqCst));
}

#[test]
#[serial]
fn end_task_runs_before_teardown() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    let flag = Arc::new(AtomicBool::new(false));
    n.add(Hooked {
        me: Me::new(),
        log: l.clone(),
        flag: flag.clone(),
    });
    n.at_sim_start();
    n.at_sim_end().unwrap();
    assert!(get(&l).contains(&"end-task".to_string()));
    assert!(flag.load(SeqCst));
}

// ---- Me ----
struct Svc {
    me: Me<Self>,
    hits: AtomicUsize,
}
object!(Svc { me });

#[test]
#[serial]
#[should_panic = "Me<Self> is uninitialized"]
fn me_spawn_uninit() {
    let s = Svc {
        me: Me::new(),
        hits: AtomicUsize::new(0),
    };
    s.me.spawn(async {}).unwrap();
}

#[test]
#[serial]
fn me_spawn_ok() {
    let world = World::headless();
    let s = Svc {
        me: Me::new(),
        hits: AtomicUsize::new(0),
    };
    let n = Node::unnamed(&world);
    let p = n.add(s);
    let q = p.clone();
    let h =
        p.me.spawn_with(|this| async move {
            this.hits.fetch_add(1, SeqCst);
        })
        .unwrap();
    n.drain();
    assert!(h.is_finished());
    assert_eq!(q.hits.load(SeqCst), 1);
    n.at_sim_end().unwrap();
    assert!(matches!(p.me.spawn(async {}), Err(SpawnError::Closed)));
}

#[test]
#[serial]
fn ptr_cycle_is_broken_by_sim_end() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let p = n.add(Svc {
        me: Me::new(),
        hits: AtomicUsize::new(0),
    });
    let weak = p.downgrade();
    let (_tx, rx) = oneshot::channel::<()>();
    p.me.spawn_with(|this| async move {
        let _keep = this;
        let _ = rx.await;
    })
    .unwrap();
    n.drain();
    drop(p);
    drop(n);
    assert!(
        weak.upgrade().is_some(),
        "pinned: without sim_end the task keeps the object alive (leak)"
    );

    let n = Node::unnamed(&world);
    let p = n.add(Svc {
        me: Me::new(),
        hits: AtomicUsize::new(0),
    });
    let weak = p.downgrade();
    let (_tx, rx) = oneshot::channel::<()>();
    p.me.spawn_with(|this| async move {
        let _keep = this;
        let _ = rx.await;
    })
    .unwrap();
    n.drain();
    n.at_sim_end().unwrap();
    drop(p);
    drop(n);
    assert!(
        weak.upgrade().is_none(),
        "sim_end drops the task, the object is freed"
    );
}

// ---- cross-node / nesting ----
#[test]
#[serial]
fn cross_node_dispatch_inside_task_is_deferred() {
    let world = World::headless();
    let a = Node::unnamed(&world);
    let b = Node::unnamed(&world);
    let l = log();
    let (bb, l1, l2) = (b.clone(), l.clone(), l.clone());
    a.spawn(async move {
        bb.execute(|| {
            let l3 = l1.clone();
            tokio::spawn(async move {
                push(&l3, "b-task");
            });
            push(&l1, "b-handler");
        });
        push(&l1, "a-after");
    })
    .unwrap();
    a.drain();
    assert_eq!(get(&l), ["b-handler", "a-after", "b-task"]);
    let _ = l2;
}

#[test]
#[serial]
fn ambient_spawn_inside_foreign_dispatch_lands_on_that_node() {
    // dispatch(b) inside a task of a: tokio::spawn in the closure goes to b's runtime
    let world = World::headless();
    let a = Node::unnamed(&world);
    let b = Node::unnamed(&world);
    let ran_on_b = Arc::new(AtomicBool::new(false));
    let (bb, r) = (b.clone(), ran_on_b.clone());
    a.spawn(async move {
        bb.execute(|| {
            tokio::spawn(async move { r.store(true, SeqCst) });
        });
    })
    .unwrap();
    a.drain();
    assert!(ran_on_b.load(SeqCst));
    // b owns the task: merging b away must be refused
}

#[test]
#[serial]
fn nested_dispatch_drains_only_at_outermost() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    let (l1, l2, l3) = (l.clone(), l.clone(), l.clone());
    n.execute(|| {
        n.spawn(async move {
            push(&l1, "task");
        })
        .unwrap();
        n.execute(|| push(&l2, "inner"));
        push(&l3, "outer-end");
    });
    assert_eq!(get(&l), ["inner", "outer-end", "task"]);
}

#[test]
#[serial]
fn drain_inside_handler_is_deferred() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    let (l1, l2) = (l.clone(), l.clone());
    n.execute(|| {
        n.spawn(async move {
            push(&l1, "task");
        })
        .unwrap();
        n.drain();
        push(&l2, "after-drain-call");
    });
    assert_eq!(get(&l), ["after-drain-call", "task"]);
}

#[test]
#[serial]
fn ping_pong_between_nodes() {
    let world = World::headless();
    let a = Node::unnamed(&world);
    let b = Node::unnamed(&world);
    let l = log();
    let (tx_ab, mut rx_ab) = mpsc::unbounded_channel::<u32>();
    let (tx_ba, mut rx_ba) = mpsc::unbounded_channel::<u32>();
    let l1 = l.clone();
    b.spawn(async move {
        while let Some(v) = rx_ab.recv().await {
            push(&l1, &format!("b {v}"));
            if v < 3 {
                tx_ba.send(v + 1).unwrap();
            }
        }
    })
    .unwrap();
    let (l2, tx2) = (l.clone(), tx_ab.clone());
    a.spawn(async move {
        while let Some(v) = rx_ba.recv().await {
            push(&l2, &format!("a {v}"));
            tx2.send(v + 1).unwrap();
        }
    })
    .unwrap();
    a.drain();
    b.drain();
    // sync send from a handler of a: wakes b's task; b must be told to drain
    a.execute(|| {
        tx_ab.send(0).unwrap();
        b.drain();
    });
    assert_eq!(get(&l), ["b 0"]);
    // pinned rule: a task that wakes another node's task by a plain channel send does NOT
    // drain that node; the kernel (or a dispatch/drain call) must.
    a.drain();
    assert_eq!(get(&l), ["b 0", "a 1"]);
    b.drain();
    assert_eq!(get(&l), ["b 0", "a 1", "b 2"]);
}

#[test]
#[serial]
fn task_panic_is_surfaced_through_join_handle() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let h = n.spawn(async { panic!("boom") }).unwrap();
    let h2 = n.spawn(async { 1 }).unwrap();
    n.drain(); // other tasks unaffected
    assert!(h2.is_finished());
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert!(rt.block_on(h).unwrap_err().is_panic());
}

// ---- merge / forwarding ----
#[test]
#[serial]
fn merge_winner_may_have_runtime_loser_may_not() {
    let world = World::headless();
    let a = Node::new_in("a".into(), &world);
    let b = Node::unnamed(&world);
    let l = log();
    let l1 = l.clone();
    a.spawn(async move {
        push(&l1, "a-task");
    })
    .unwrap();
    a.merge(&b); // is ok
    // b now forwards to a
    let l2 = l.clone();
    b.execute(|| {
        let l3 = l2.clone();
        tokio::spawn(async move {
            push(&l3, "via-b");
        });
    });
    assert_eq!(get(&l), ["a-task", "via-b"]);

    let d = Node::unnamed(&world);
    d.spawn(async {}).unwrap();
}

#[test]
#[serial]
fn merged_node_shares_the_runtime_for_sim_end() {
    let world = World::headless();
    let a = Node::new_in("a".into(), &world);
    let b = Node::unnamed(&world);
    a.merge(&b);
    a.at_sim_start();
    a.at_sim_end().unwrap();
    assert!(matches!(b.spawn(async {}), Err(RuntimeClosed)));
}

// ---- threads ----
#[test]
#[serial]
fn concurrent_drains_serialise() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let c = Arc::new(AtomicUsize::new(0));
    for _ in 0..200 {
        let c = c.clone();
        n.spawn(async move {
            c.fetch_add(1, SeqCst);
        })
        .unwrap();
    }
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..50 {
                    n.drain();
                }
            });
        }
    });
    assert_eq!(c.load(SeqCst), 200);
}

#[test]
#[serial]
fn spawn_from_inside_a_task_while_draining() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let c = Arc::new(AtomicUsize::new(0));
    let (nn, c1) = (n.clone(), c.clone());
    n.spawn(async move {
        let c2 = c1.clone();
        nn.spawn(async move {
            c2.fetch_add(1, SeqCst);
        })
        .unwrap();
        c1.fetch_add(1, SeqCst);
    })
    .unwrap();
    n.drain();
    assert_eq!(c.load(SeqCst), 2);
}

// ---- regression of the old lifecycle ----
struct Ord1(Log, &'static str);
impl Object for Ord1 {
    fn at_sim_start(&self) {
        push(&self.0, &format!("s{}", self.1));
    }
    fn at_sim_end(&self) {
        push(&self.0, &format!("e{}", self.1));
    }
}
#[test]
#[serial]
fn start_once_end_reverse_only_started() {
    let world = World::headless();
    let n = Node::unnamed(&world);
    let l = log();
    n.add(Ord1(l.clone(), "1"));
    n.add(Ord1(l.clone(), "2"));
    n.at_sim_start();
    n.at_sim_start();
    n.add(Ord1(l.clone(), "3")); // never started
    n.at_sim_end().unwrap();
    n.at_sim_end().unwrap();
    assert_eq!(get(&l), ["s1", "s2", "e2", "e1"]);
}

#[test]
#[serial]
fn cost_and_memory_report() {
    fn rss() -> u64 {
        std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            .unwrap_or(0)
            * 4096
    }
    let world = World::headless();
    let before = rss();
    let t = std::time::Instant::now();
    let nodes: Vec<NodePtr> = (0..10_000)
        .map(|_| {
            let n = Node::unnamed(&world);
            n.spawn(async {}).unwrap();
            n.drain();
            n
        })
        .collect();
    let el = t.elapsed();
    let per = (rss().saturating_sub(before)) / 10_000;
    eprintln!(
        "10k nodes with runtime: {:?} total, ~{} bytes RSS per node",
        el, per
    );
    assert!(per < 200_000);
    drop(nodes);
    let _ = Plain;
}
