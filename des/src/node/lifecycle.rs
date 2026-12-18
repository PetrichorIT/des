use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    sync::Arc,
};

use fxhash::FxHashMap;
use tokio::task::yield_now;

use crate::{
    Error, ErrorKind, Failure, JoinErrorKind,
    node::{
        Node, Object,
        proc::{Harness, NodeActiveGuard},
    },
    runtime::NodeEventKind,
};

// # Main API

impl Node {
    pub(crate) fn handle_node_scope(self: &Arc<Self>, _kind: NodeEventKind) {
        let guard = NodeActiveGuard::activate(self);
        self.driver_wakup_handles();

        for leaf in self.get_all::<dyn Object>() {
            self.set_activation(leaf.owner);
            let (tasks, rt) = self.get_tokio(leaf.owner);

            tasks.block_on(&rt, async {
                yield_now().await;
            });
        }

        self.finish(guard);
    }

    pub(crate) fn at_sim_start(self: &Arc<Self>) {
        let guard = NodeActiveGuard::activate(self);
        self.driver_wakup_handles();

        for leaf in self.get_all::<dyn Object>() {
            self.set_activation(leaf.owner);
            let (tasks, rt) = self.get_tokio(leaf.owner);

            tasks.block_on(&rt, async {
                let handler = leaf;

                Harness::new(self).exec(|| handler.at_sim_start()).catch();
                yield_now().await;
            });
        }

        self.finish(guard);
    }

    pub(crate) fn at_sim_end(self: &Arc<Self>) -> Result<(), Failure> {
        let guard = NodeActiveGuard::activate(self);
        self.driver_wakup_handles();

        let mut errors = Vec::<Error>::new();
        for leaf in self.get_all::<dyn Object>() {
            self.set_activation(leaf.owner);
            let (tasks, rt) = self.get_tokio(leaf.owner);

            let err = tasks
                .block_on(&rt, async {
                    let mut result = Ok(());
                    Harness::new(self)
                        .exec(|| result = leaf.at_sim_end())
                        .catch();
                    result?;

                    yield_now().await;
                    Ok::<(), Error>(())
                })
                .err();
            errors.extend(err);
        }

        self.join_all_at_sim_end(&guard)?;

        self.finish(guard);

        self.export_statistics_report()?;

        Ok(())
    }
}

// # Helpers

impl Node {
    fn join_all_at_sim_end(&self, _guard: &NodeActiveGuard) -> Result<(), Vec<Error>> {
        let mut error = self.try_join_all().err().unwrap_or_default();
        let path = self.path();
        for _ in self.table.write().proc.joining.drain(..) {
            error.push(Error::new(
                path.clone(),
                ErrorKind::JoinError(JoinErrorKind::NotFinished),
            ));
        }

        if error.is_empty() { Ok(()) } else { Err(error) }
    }

    fn try_join_all(&self) -> Result<(), Vec<Error>> {
        let mut t = self.table.write();
        if t.proc.joining.is_empty() {
            return Ok(());
        }

        let mut error = Vec::new();

        // NOTE: calling this requires RNG to be set, to seed the runtime;
        // we want to do that only after the lazy cell has been inited but no such API exists.
        // -> check handles.len(), since they can only reaonsably be set after the first real activation of the node
        let _guard = t.proc.rt.enter();

        let rt = t.proc.rt.clone();

        let mut remaining_handles = Vec::new();
        for handle in t.proc.joining.drain(..) {
            if !handle.is_finished() {
                remaining_handles.push(handle);
                continue;
            }

            match rt.block_on(handle) {
                Ok(()) => {}
                Err(e) if e.is_panic() => {
                    // Should be reported already using the panic-hook
                }
                Err(e) => error.push(Error::new_current(ErrorKind::JoinError(
                    JoinErrorKind::Tokio(e),
                ))),
            }
        }

        t.proc.joining = remaining_handles;

        if error.is_empty() { Ok(()) } else { Err(error) }
    }

    fn export_statistics_report(&self) -> Result<(), Failure> {
        if let Some(dir) = self.globals().dir() {
            let mut statistics = FxHashMap::default();
            for key in self.prop_keys() {
                let prop = self.prop_raw(&key);
                if prop.is_statistic()
                    && let Some(encoded) = prop.as_value()
                {
                    statistics.insert(key, encoded);
                }
            }

            if !statistics.is_empty() {
                let mut path = dir;
                path.push(self.path().as_str());
                path.set_extension("statistics.yml");

                if let Some(parent) = path.parent() {
                    let _ = fs::create_dir_all(parent);
                }

                let mut file = BufWriter::new(File::create(path)?);
                file.write_all(
                    serde_norway::to_string(&statistics)
                        .map_err(Error::other)?
                        .as_bytes(),
                )?;
            }
        }
        Ok(())
    }
}
