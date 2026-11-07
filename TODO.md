### Issues

1) Current unwind behaviour is inconsistent between sync and async 
   -> will never be simple as long as this distinction exist

2) Runtime/Builder is never used for other cases than Sim -> remove complexity

3) Tokio Time integration

### Solutions

- needs tokio PR

### Idea: Sync Points

Certain distributed algorithms like routing require some kind of synchronization
this can be archived using at_sim_start-stages but not with any other way
=> sync points

- Global register to match same group
- local: `SyncPoint::(ID, CFG).await`
- global: List of wakers
- trigger: CFG dependent: manual `SyncPoint::trigger` or global-timeout (in cfg)

To be learned:
- calling wakers of inactive runtimes


## Serializability

> according to serde / facet spec

- Many things are Arc<T> -> must ensure that to just eq-by-content, but ptr-eq
- Create eq-by-content first, onLoad match to appropriate instances
- Make final state inspectable

### V7 Ideas

NS-3 inspired:
- a Node as a container for all functional modules
- if needed fmod holds custom ref types to related notes
- declare identifiable channels (not i the gate-chain sense) to combine fmods
