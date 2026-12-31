#!/bin/bash

echo "[des-net-utils]"
cargo build -p des-sync-utils

echo "[des-macros-core]"
cargo build -p des-macros-core

echo "[des-macros]"
cargo build -p des-macros

echo "[des]"
cargo build -p des
echo "[des] cqueue"
cargo build -p des --features cqueue
echo "[des] net"
cargo build -p des


# 'tests' build
# ... dependent on target 'des'
echo "[examples]"
cargo build --examples
