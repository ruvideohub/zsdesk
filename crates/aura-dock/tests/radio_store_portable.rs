//! Portable harness: exercise actual storage and parser without a Windows UI.
extern crate self as aura_core;
#[path="../../aura-core/src/atomic_file.rs"] pub mod atomic_file;
#[path="../src/radio_playlist.rs"] mod radio_playlist;
#[path="../src/radio_store.rs"] mod radio_store;
